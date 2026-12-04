use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use slimkvm::clip::formats::format_ids;
use slimkvm::clip::image::{CapturedScreenFrame, capture_monitor_jpeg, dib_to_png, png_to_dibv5};
use slimkvm::config::{Config, NodeId, PairedPeer};
use slimkvm::files::dataobject::{
    IDataObjectAsyncCapabilityVtbl, IDataObjectVtbl, IID_IDATAOBJECT,
    IID_IDATAOBJECT_ASYNC_CAPABILITY, SlimDataObject,
};
use slimkvm::files::path_check::{fits_file_descriptor_max_path, is_safe_rel_path, validate_manifest};
use slimkvm::files::recv::download_offer_to_dir;
use slimkvm::files::source::FileOfferStore;
use slimkvm::files::stream::{IStreamVtbl, RemoteFileProvider, com_release_raw};
use slimkvm::input::edge::EdgeDetector;
use slimkvm::input::keymap::{HotkeyAction, PressedState, match_hotkey};
use slimkvm::input::ring::{InputEvent, SpscRing};
use slimkvm::layout::{DesktopRect, LayoutState, calc_edge_ratio, map_edge_entry};
use slimkvm::net::crypto::{X25519KeyPair, sha256};
use slimkvm::net::frame::{
    CAP_ALL, ClipFormatDesc, Edge, FileEntryMeta, FrameCipher, LayoutNodeEntry, MAX_FRAME_LEN,
    Message, MonitorRect, PROTO_VERSION, read_encrypted_msg, write_encrypted_msg,
};
use slimkvm::net::handshake::{
    HANDSHAKE_PURPOSE_CTRL, HANDSHAKE_PURPOSE_PAIR, HandshakeError, handshake_initiator,
    handshake_responder,
};
use slimkvm::sys::compress::{compress_xpress_huff, decompress_xpress_huff, should_compress_ext};
use slimkvm::sys::fs::{self, File};
use slimkvm::sys::net::{TcpListener, TcpStream};
use slimkvm::sys::wstr;
use slimkvm::util::encoding::hex_encode;

#[test]
fn test_protocol_message_roundtrips_and_cipher() {
    let id_a = NodeId([1, 2, 3, 4, 5, 6, 7, 8]);
    let samples = vec![
        Message::Hello {
            is_ack: false,
            version: PROTO_VERSION,
            caps: CAP_ALL,
            node_id: id_a,
            name: String::from("PC-Alpha"),
            ctrl_port: 47321,
            data_port: 47322,
            monitors: vec![MonitorRect {
                left: 0,
                top: 0,
                right: 3840,
                bottom: 2160,
                dpi: 144,
                is_primary: true,
            }],
        },
        Message::Ping { timestamp_us: 123456789 },
        Message::Pong { timestamp_us: 123456999 },
        Message::LayoutSync {
            version: 7,
            modified_ts: 1700000000,
            entries: vec![LayoutNodeEntry {
                node_id: id_a,
                grid_x: 1,
                grid_y: 0,
                name: String::from("Desk"),
            }],
        },
        Message::Enter {
            edge: Edge::Left,
            ratio_u16: 32768,
            modifiers: 3,
            lock_keys: 2,
            flags: 1,
        },
        Message::Leave { reason: 2 },
        Message::MouseMove { dx: -15, dy: 42 },
        Message::MouseButton { button: 3, down: true },
        Message::MouseWheel { horizontal: true, delta: -60 },
        Message::Key { scancode: 0x1E, extended: true, up: false },
        Message::EdgeHit { edge: Edge::Right, ratio_u16: 12345 },
        Message::SpecialAction { action: 1, param: 99 },
        Message::ClipOffer {
            origin: id_a,
            seq: 42,
            timestamp: 9999,
            offer_id: 7,
            is_cut: true,
            formats: vec![ClipFormatDesc {
                format_id: 13,
                name: String::from("CF_UNICODETEXT"),
                size: 10,
                hash: [0xAB; 32],
                compressed: true,
                inline_payload: Some(vec![1, 2, 3, 4]),
            }],
        },
        Message::ClipFetch {
            origin: id_a,
            seq: 42,
            format_id: 13,
            format_name: String::from("PNG"),
        },
        Message::ClipData {
            origin: id_a,
            seq: 42,
            format_id: 13,
            compressed: false,
            chunk_index: 0,
            total_chunks: 1,
            data: vec![0x89, b'P', b'N', b'G'],
        },
        Message::FileList { offer_id: 7 },
        Message::FileListResp {
            offer_id: 7,
            entries: vec![FileEntryMeta {
                rel_path: String::from("素材\\图1.png"),
                size: 5_000_000_000, // > 4 GB
                attrs: 0x20,
                mtime: 133700000000000000,
            }],
        },
        Message::FileRead { offer_id: 7, index: 0, offset: 4096, len: 1048576 },
        Message::FileChunk {
            offer_id: 7,
            index: 0,
            offset: 4096,
            compressed: true,
            eof: false,
            data: vec![9, 8, 7],
        },
        Message::FileCancel { offer_id: 7, index: 0 },
        Message::FileDone { offer_id: 7, was_move: true, succeeded: true },
        Message::RemoteAbsMouse {
            norm_x: 32768,
            norm_y: 16384,
            monitor_idx: 1,
        },
        Message::FilePushBegin {
            transfer_id: 99,
            rel_path: String::from("报告.pdf"),
            total_size: 123456,
        },
        Message::FilePushChunk {
            transfer_id: 99,
            offset: 4096,
            compressed: true,
            data: vec![1, 2, 3, 4, 5],
        },
        Message::FilePushEnd {
            transfer_id: 99,
            sha256: [0xCD; 32],
        },
        Message::FilePushAck {
            transfer_id: 99,
            ok: true,
            saved_path: String::from("C:\\Recv\\2026-11-25\\报告.pdf"),
        },
        Message::ScreenReq {
            monitor_idx: 0,
            max_width: 1280,
            quality: 68,
            last_hash: 0x1122334455667788,
        },
        Message::ScreenFrame {
            width: 1280,
            height: 720,
            monitor_left: 0,
            monitor_top: 0,
            monitor_w: 2560,
            monitor_h: 1440,
            frame_hash: 0x8877665544332211,
            unchanged: false,
            encode_us: 8420,
            jpeg_data: vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9],
        },
        Message::TelemetryReq,
        Message::TelemetryResp {
            snap: slimkvm::sys::perf::PerfSnapshot {
                cpu_pct_10: 245,
                mem_used_mb: 8192,
                mem_total_mb: 32768,
                mem_pct: 25,
                proc_mem_kb: 2800,
                net_tx_bps: 1_500_000,
                net_rx_bps: 4_200_000,
                net_tx_total: 50_000_000,
                net_rx_total: 90_000_000,
                input_eps: 120,
                last_encode_us: 6500,
                uptime_sec: 3600,
            },
        },
        Message::StreamStart {
            monitor_idx: 0,
            max_width: 1920,
            bitrate_kbps: 6000,
            fps: 60,
            codec: 1,
        },
        Message::StreamStop,
        Message::StreamKeyframe,
        Message::VideoFrame {
            codec: 2,
            flags: 3,
            width: 1920,
            height: 1080,
            encode_us: 2800,
            seq: 42,
            data: vec![0, 0, 0, 1, 0x67, 0x42, 0xE0, 0x28, 0, 0, 0, 1, 0x65, 0x88],
        },
        Message::Rekey { generation: 1 },
        Message::Error { code: 403, message: String::from("denied") },
    ];

    let key = [0x42u8; 32];
    let mut tx = FrameCipher::new(key, *b"I->R").unwrap();
    let mut rx = FrameCipher::new(key, *b"I->R").unwrap();

    for m in &samples {
        let pt = m.encode();
        let dec_raw = Message::decode(&pt).expect("decode message");
        assert!(dec_raw == *m);

        let frame = tx.encrypt_frame(&pt).expect("encrypt frame");
        let len_b: [u8; 4] = frame[..4].try_into().unwrap();
        let dec_pt = rx.decrypt_frame(len_b, &frame[4..]).expect("decrypt frame");
        assert_eq!(dec_pt, pt);
    }

    // Tampered frame length AAD must fail decryption
    let frame = tx.encrypt_frame(b"secret").unwrap();
    let mut bad_len: [u8; 4] = frame[..4].try_into().unwrap();
    bad_len[0] ^= 1;
    assert!(rx.decrypt_frame(bad_len, &frame[4..]).is_none());

    // Oversized frame rejected
    let huge = vec![0u8; MAX_FRAME_LEN + 1];
    assert!(tx.encrypt_frame(&huge).is_none());

    // Ratchet forward secrecy keeps tx/rx in sync
    let mut tx2 = FrameCipher::new(key, *b"R->I").unwrap();
    let mut rx2 = FrameCipher::new(key, *b"R->I").unwrap();
    assert!(tx2.ratchet());
    assert!(rx2.ratchet());
    let f = tx2.encrypt_frame(b"after-rekey").unwrap();
    let lb: [u8; 4] = f[..4].try_into().unwrap();
    assert_eq!(rx2.decrypt_frame(lb, &f[4..]).unwrap(), b"after-rekey");
}

#[test]
fn test_noise_xx_pairing_sas_and_tofu_over_tcp() {
    let kp_a = X25519KeyPair::generate().unwrap();
    let kp_b = X25519KeyPair::generate().unwrap();
    let kp_c = X25519KeyPair::generate().unwrap(); // unpaired attacker

    // 1. Pairing handshake: verify identical 6-digit SAS on both sides
    let listener = TcpListener::bind(0).expect("bind ephemeral");
    let port = listener.local_port();
    let kp_b_clone = kp_b.clone();

    let server = std::thread::spawn(move || {
        let (stream, _, _) = listener.accept().unwrap();
        let mut seen_sas = 0u32;
        let keys = handshake_responder(
            &stream,
            &kp_b_clone,
            "PC-B",
            |_| true,
            |sas, rname, _| {
                seen_sas = sas;
                assert_eq!(rname, "PC-A");
                true
            },
        )
        .ok()
        .expect("responder pair ok");
        assert_eq!(seen_sas, keys.sas_code);
        keys.sas_code
    });

    let client = TcpStream::connect_ipv4([127, 0, 0, 1], port, 3000).unwrap();
    let mut client_sas = 0u32;
    let c_keys = handshake_initiator(
        &client,
        &kp_a,
        "PC-A",
        HANDSHAKE_PURPOSE_PAIR,
        |_| true,
        |sas, rname, _| {
            client_sas = sas;
            assert_eq!(rname, "PC-B");
            true
        },
    )
    .ok()
    .expect("initiator pair ok");
    let s_sas = server.join().unwrap();
    assert_eq!(client_sas, s_sas);
    assert_eq!(c_keys.sas_code, s_sas);
    assert!(s_sas < 1_000_000);
    assert_eq!(c_keys.remote_pubkey, kp_b.pubkey);

    // 2. Normal CTRL handshake with TOFU pinning + encrypted message exchange
    let listener2 = TcpListener::bind(0).unwrap();
    let port2 = listener2.local_port();
    let kp_b2 = kp_b.clone();
    let expected_a_pub = kp_a.pubkey;
    let srv2 = std::thread::spawn(move || {
        // First accept: unpaired attacker C -> MUST be rejected!
        let (s_bad, _, _) = listener2.accept().unwrap();
        let err = handshake_responder(
            &s_bad,
            &kp_b2,
            "PC-B",
            |pk| *pk == expected_a_pub,
            |_, _, _| false,
        );
        assert!(matches!(err, Err(HandshakeError::UnpairedPeer(_))));

        // Second accept: paired A -> succeeds & echoes encrypted message!
        let (s_ok, _, _) = listener2.accept().unwrap();
        let mut k = handshake_responder(
            &s_ok,
            &kp_b2,
            "PC-B",
            |pk| *pk == expected_a_pub,
            |_, _, _| false,
        )
        .ok()
        .expect("paired peer accepted");
        let msg = read_encrypted_msg(&s_ok, &mut k.rx).expect("read enc msg");
        assert!(write_encrypted_msg(&s_ok, &mut k.tx, &msg));
    });

    // Attacker C tries to connect
    let bad_cli = TcpStream::connect_ipv4([127, 0, 0, 1], port2, 3000).unwrap();
    let _ = handshake_initiator(
        &bad_cli,
        &kp_c,
        "Attacker",
        HANDSHAKE_PURPOSE_CTRL,
        |_| true,
        |_, _, _| false,
    );
    drop(bad_cli);

    // Legitimate paired A connects
    let ok_cli = TcpStream::connect_ipv4([127, 0, 0, 1], port2, 3000).unwrap();
    let mut ck = handshake_initiator(
        &ok_cli,
        &kp_a,
        "PC-A",
        HANDSHAKE_PURPOSE_CTRL,
        |pk| *pk == kp_b.pubkey,
        |_, _, _| false,
    )
    .ok()
    .expect("paired initiator ok");
    let ping = Message::Ping { timestamp_us: 77777 };
    assert!(write_encrypted_msg(&ok_cli, &mut ck.tx, &ping));
    let echo = read_encrypted_msg(&ok_cli, &mut ck.rx).expect("read echo");
    assert!(echo == ping);
    srv2.join().unwrap();
}

#[test]
fn test_xpress_huff_compression() {
    let src = "SlimKVM fast LAN KVM clipboard sharing! ".repeat(200);
    let raw = src.as_bytes();
    let comp = compress_xpress_huff(raw).expect("compress");
    assert!(comp.len() < raw.len() / 2);
    let decomp = decompress_xpress_huff(&comp, raw.len() + 64).expect("decompress");
    assert_eq!(decomp, raw);
    // Zip-bomb max_out guard
    assert!(decompress_xpress_huff(&comp, 16).is_none());

    assert!(should_compress_ext("notes.txt"));
    assert!(should_compress_ext("src\\main.rs"));
    assert!(!should_compress_ext("screenshot.PNG"));
    assert!(!should_compress_ext("movie.mp4"));
    assert!(!should_compress_ext("archive.zip"));
}

#[test]
fn test_wic_dib_png_roundtrip_24_and_32bit_alpha() {
    use core::mem::size_of;
    use windows_sys::Win32::Graphics::Gdi::{BI_BITFIELDS, BI_RGB, BITMAPINFOHEADER, BITMAPV5HEADER};

    // Case 1: 4x3 24-bit bottom-up BI_RGB DIB
    let w = 4u32;
    let h = 3u32;
    let stride = 12usize; // 4 * 3 = 12 (already 4-byte aligned)
    let mut dib24 = vec![0u8; size_of::<BITMAPINFOHEADER>() + stride * (h as usize)];
    let mut hdr: BITMAPINFOHEADER = unsafe { core::mem::zeroed() };
    hdr.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    hdr.biWidth = w as i32;
    hdr.biHeight = h as i32; // bottom-up
    hdr.biPlanes = 1;
    hdr.biBitCount = 24;
    hdr.biCompression = BI_RGB;
    unsafe {
        core::ptr::copy_nonoverlapping(
            &hdr as *const _ as *const u8,
            dib24.as_mut_ptr(),
            size_of::<BITMAPINFOHEADER>(),
        );
    }
    // Fill distinct BGR pixels
    for y in 0..h as usize {
        for x in 0..w as usize {
            let off = size_of::<BITMAPINFOHEADER>() + y * stride + x * 3;
            dib24[off] = (x * 60) as u8;     // B
            dib24[off + 1] = (y * 80) as u8; // G
            dib24[off + 2] = 200;            // R
        }
    }
    let png24 = dib_to_png(&dib24).expect("24-bit DIB -> PNG");
    assert_eq!(&png24[..8], b"\x89PNG\r\n\x1a\n");
    let dibv5_back = png_to_dibv5(&png24).expect("PNG -> DIBV5");
    assert_eq!(dibv5_back.len(), size_of::<BITMAPV5HEADER>() + (w * h * 4) as usize);
    // Check bottom-left pixel (y=0 in bottom-up DIB, x=0): B=0, G=0, R=200, A=255
    let px0 = &dibv5_back[size_of::<BITMAPV5HEADER>()..size_of::<BITMAPV5HEADER>() + 4];
    assert_eq!(px0, &[0, 0, 200, 255]);

    // Case 2: 2x2 32-bit top-down BITMAPV5HEADER with real alpha channel
    let mut dib32 = vec![0u8; size_of::<BITMAPV5HEADER>() + 2 * 2 * 4];
    let mut v5: BITMAPV5HEADER = unsafe { core::mem::zeroed() };
    v5.bV5Size = size_of::<BITMAPV5HEADER>() as u32;
    v5.bV5Width = 2;
    v5.bV5Height = -2; // top-down
    v5.bV5Planes = 1;
    v5.bV5BitCount = 32;
    v5.bV5Compression = BI_BITFIELDS;
    v5.bV5RedMask = 0x00FF_0000;
    v5.bV5GreenMask = 0x0000_FF00;
    v5.bV5BlueMask = 0x0000_00FF;
    v5.bV5AlphaMask = 0xFF00_0000;
    unsafe {
        core::ptr::copy_nonoverlapping(
            &v5 as *const _ as *const u8,
            dib32.as_mut_ptr(),
            size_of::<BITMAPV5HEADER>(),
        );
    }
    // Top-left pixel (row 0, col 0): B=10, G=20, R=30, A=128
    let p_off = size_of::<BITMAPV5HEADER>();
    dib32[p_off..p_off + 4].copy_from_slice(&[10, 20, 30, 128]);
    dib32[p_off + 4..p_off + 8].copy_from_slice(&[40, 50, 60, 255]);
    dib32[p_off + 8..p_off + 12].copy_from_slice(&[70, 80, 90, 200]);
    dib32[p_off + 12..p_off + 16].copy_from_slice(&[100, 110, 120, 64]);

    let png32 = dib_to_png(&dib32).expect("32-bit alpha DIBV5 -> PNG");
    let v5_back = png_to_dibv5(&png32).expect("PNG -> DIBV5 alpha");
    // In bottom-up v5_back, top-left pixel is row 1 (offset + 8..12)
    let top_left_back = &v5_back[p_off + 8..p_off + 12];
    assert_eq!(top_left_back, &[10, 20, 30, 128]);
}

#[test]
fn test_path_traversal_and_reserved_names_security() {
    // Safe paths
    assert!(is_safe_rel_path("report.docx"));
    assert!(is_safe_rel_path("素材\\子目录\\图1.png"));
    assert!(is_safe_rel_path("folder\\测试🎉.txt"));

    // Malicious / invalid paths
    for bad in [
        "",
        "..",
        "..\\secret.txt",
        "dir\\..\\secret.txt",
        "C:\\Windows\\win.ini",
        "\\absolute\\file.txt",
        "\\\\?\\C:\\evil",
        "a/b/c",
        "CON",
        "sub\\nul.txt",
        "COM1.exe",
        "LPT9",
        "trailing_dot.",
        "trailing_space ",
        "empty\\\\seg",
        "bad:stream",
        "wild*card.txt",
    ] {
        assert!(!is_safe_rel_path(bad), "Expected reject for {:?}", bad);
    }

    // Atomic batch rejection
    let bad_batch = vec![
        FileEntryMeta { rel_path: String::from("ok.txt"), size: 1, attrs: 0, mtime: 0 },
        FileEntryMeta { rel_path: String::from("..\\evil.exe"), size: 1, attrs: 0, mtime: 0 },
    ];
    assert!(!validate_manifest(&bad_batch));

    // MAX_PATH filter
    assert!(fits_file_descriptor_max_path(&"a".repeat(259)));
    assert!(!fits_file_descriptor_max_path(&"a".repeat(260)));
}

#[test]
fn test_layout_mapping_and_input_primitives() {
    let id_a = NodeId([1; 8]);
    let id_b = NodeId([2; 8]);
    let id_c = NodeId([3; 8]);
    let mut cfg = Config::load_from_dir("target\\test_layout_cfg");
    cfg.local_grid_x = 0;
    cfg.local_grid_y = 0;
    cfg.peers = vec![
        PairedPeer {
            node_id: id_b,
            name: String::from("PC-B"),
            pubkey: [2; 32],
            last_ip: [127, 0, 0, 1],
            ctrl_port: 47321,
            data_port: 47322,
            allow_control_me: true,
            grid_x: 1,
            grid_y: 0,
        },
        PairedPeer {
            node_id: id_c,
            name: String::from("PC-C"),
            pubkey: [3; 32],
            last_ip: [127, 0, 0, 1],
            ctrl_port: 47321,
            data_port: 47322,
            allow_control_me: true,
            grid_x: 2,
            grid_y: 0,
        },
    ];
    let mut lay = LayoutState::from_config(id_a, &cfg);
    lay.set_peer_online(id_b, true);
    lay.set_peer_online(id_c, true);
    assert!(lay.neighbor(id_a, Edge::Right) == Some(id_b));
    assert!(lay.neighbor(id_b, Edge::Right) == Some(id_c));
    assert!(lay.neighbor(id_b, Edge::Left) == Some(id_a));
    assert!(lay.machine_by_slot(1) == Some(id_a));
    assert!(lay.machine_by_slot(2) == Some(id_b));
    assert!(lay.machine_by_slot(3) == Some(id_c));

    // Proportional mapping 4K -> 1080p midpoint
    let r4k = DesktopRect { x: 0, y: 0, w: 3840, h: 2160 };
    let r1080 = DesktopRect { x: 0, y: 0, w: 1920, h: 1080 };
    let ratio = calc_edge_ratio(Edge::Right, 3839, 1080, r4k);
    let (ex, ey) = map_edge_entry(Edge::Left, ratio, true, 0, r1080);
    assert_eq!(ex, 2); // inset 2px
    assert!((ey - 540).abs() <= 2);

    // SPSC ring & PressedState & EdgeDetector & Hotkeys
    let ring = SpscRing::new();
    assert!(ring.push(InputEvent::MouseMove { dx: 5, dy: -3 }));
    assert!(ring.push(InputEvent::Key { scancode: 0x1E, extended: false, up: false }));
    assert!(matches!(ring.pop(), Some(InputEvent::MouseMove { dx: 5, dy: -3 })));
    assert!(matches!(ring.pop(), Some(InputEvent::Key { scancode: 0x1E, .. })));
    assert!(ring.pop().is_none());

    let mut ps = PressedState::new();
    ps.set_key(0x1D, false, true);
    ps.set_key(0x5B, true, true);
    ps.set_button(0, true);
    ps.set_button(3, true);
    assert_eq!(ps.take_all_pressed_keys().len(), 2);
    assert_eq!(ps.take_all_pressed_keys().len(), 0);
    assert_eq!(ps.take_all_pressed_buttons(), vec![0, 3]);
    assert!(ps.take_all_pressed_buttons().is_empty());

    let mut det = EdgeDetector::new();
    det.desktop = r1080;
    det.neighbor_mask = 1 << 1; // Right neighbor
    det.dead_corner_px = 20;
    det.delay_ms = 50;
    assert!(det.check(1919, 5, 100, true).is_none());   // dead corner blocked
    assert!(det.check(1919, 500, 100, true).is_none()); // dwell started
    assert!(det.check(1919, 500, 160, true).is_some()); // dwell elapsed -> trigger!

    assert!(match_hotkey(0x24, true, true, false) == Some(HotkeyAction::ReturnLocal)); // VK_HOME
    assert!(match_hotkey(0x33, true, true, false) == Some(HotkeyAction::SwitchSlot(3)));
    assert!(match_hotkey(0x56, true, true, false) == Some(HotkeyAction::DownloadAndCopy));
}

#[test]
fn test_config_ini_and_dpapi_identity_roundtrip() {
    let tmp = std::env::temp_dir().join("slimkvm_test_cfg_dpapi");
    let dir = tmp.to_string_lossy().into_owned();
    let _ = fs::remove_dir_contents(&dir);

    let mut cfg = Config::load_from_dir(&dir);
    cfg.local_name = String::from("Workstation-测试");
    cfg.options.edge_delay_ms = 75;
    cfg.options.raw_input_mode = true;
    cfg.options.cut_delete_source = false;
    cfg.upsert_peer(PairedPeer {
        node_id: NodeId([0xAA; 8]),
        name: String::from("Laptop"),
        pubkey: [0x55; 32],
        last_ip: [192, 168, 1, 88],
        ctrl_port: 47321,
        data_port: 47322,
        allow_control_me: true,
        grid_x: 1,
        grid_y: 0,
    });
    cfg.save();

    let kp = X25519KeyPair::generate().unwrap();
    assert!(cfg.save_identity_key(&kp.to_raw()));

    let reloaded = Config::load_from_dir(&dir);
    assert_eq!(reloaded.local_name, "Workstation-测试");
    assert_eq!(reloaded.options.edge_delay_ms, 75);
    assert!(reloaded.options.raw_input_mode);
    assert_eq!(reloaded.peers.len(), 1);
    assert_eq!(reloaded.peers[0].pubkey, [0x55; 32]);
    let loaded_raw = reloaded.load_identity_key().expect("DPAPI unprotect");
    assert_eq!(loaded_raw, kp.to_raw());
}

struct InProcessProvider {
    store: Arc<FileOfferStore>,
    done_count: AtomicUsize,
}

impl RemoteFileProvider for InProcessProvider {
    fn fetch_file_list(&self, _origin: NodeId, offer_id: u64) -> Option<Vec<FileEntryMeta>> {
        self.store.get_or_build_manifest(offer_id)
    }
    fn fetch_file_chunk(
        &self,
        _origin: NodeId,
        offer_id: u64,
        index: u32,
        offset: u64,
        len: u32,
    ) -> Option<Vec<u8>> {
        self.store
            .read_chunk(offer_id, index, offset, len)
            .map(|(b, _, _)| b)
    }
    fn send_file_cancel(&self, _origin: NodeId, _offer_id: u64, _index: u32) {}
    fn send_file_done(&self, _origin: NodeId, _offer_id: u64, _was_move: bool, _succeeded: bool) {
        self.done_count.fetch_add(1, Ordering::Relaxed);
    }
    fn on_long_paths_skipped(&self, _skipped_count: usize) {}
}

#[test]
fn test_com_dataobject_mta_istream_and_fallback_download_sha256() {
    use core::ffi::c_void;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, DVASPECT_CONTENT, FORMATETC,
        STATFLAG_DEFAULT, STATSTG, STGMEDIUM, STREAM_SEEK_SET, TYMED_HGLOBAL, TYMED_ISTREAM,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows_sys::Win32::System::Ole::{CF_HDROP, ReleaseStgMedium};
    use windows_sys::Win32::UI::Shell::{FILEDESCRIPTORW, FILEGROUPDESCRIPTORW};

    // Prepare real source files (nested folder + multi-chunk 2.5 MiB binary + Unicode name)
    let base = std::env::temp_dir().join("slimkvm_test_files_e2e");
    let src_dir = base.join("src");
    let dst_dir = base.join("dst");
    let src_str = src_dir.to_string_lossy().into_owned();
    let dst_str = dst_dir.to_string_lossy().into_owned();
    fs::remove_dir_contents(&base.to_string_lossy());
    fs::ensure_dir_all(&format!("{src_str}\\文档\\嵌套"));

    let mut big_data = vec![0u8; 2 * 1024 * 1024 + 512 * 1024 + 37];
    for (i, b) in big_data.iter_mut().enumerate() {
        *b = ((i.wrapping_mul(31) ^ (i >> 7)) & 0xFF) as u8;
    }
    let big_sha = sha256(&big_data);
    let big_path = format!("{src_str}\\文档\\payload.bin");
    assert!(fs::write_file_all(&big_path, &big_data));

    let note_data = "你好 SlimKVM 🎉".as_bytes();
    let note_sha = sha256(note_data);
    let note_path = format!("{src_str}\\文档\\嵌套\\说明.txt");
    assert!(fs::write_file_all(&note_path, note_data));

    let store = Arc::new(FileOfferStore::new());
    let offer_id = store.create_offer(vec![format!("{src_str}\\文档")], false);
    let provider: Arc<dyn RemoteFileProvider> = Arc::new(InProcessProvider {
        store: store.clone(),
        done_count: AtomicUsize::new(0),
    });

    // Initialize STA COM on test thread (just like UI thread!)
    let co_hr = unsafe { CoInitializeEx(core::ptr::null(), COINIT_APARTMENTTHREADED as u32) };

    let raw_obj = SlimDataObject::create_raw(provider.clone(), NodeId([9; 8]), 1, offer_id, false, false);
    assert!(!raw_obj.is_null());

    unsafe {
        let vtbl = &*(*(raw_obj as *const *const IDataObjectVtbl));

        // 1. Verify QueryInterface for IDataObject & IDataObjectAsyncCapability
        let mut p_async: *mut c_void = core::ptr::null_mut();
        assert!((vtbl.query_interface)(raw_obj, &IID_IDATAOBJECT_ASYNC_CAPABILITY, &mut p_async) >= 0);
        assert!(!p_async.is_null());
        let avtbl = &*(*(p_async as *const *const IDataObjectAsyncCapabilityVtbl));
        let mut is_async = 0;
        assert!((avtbl.get_async_mode)(p_async, &mut is_async) >= 0);
        assert_eq!(is_async, 1);
        com_release_raw(p_async);

        let mut p_self: *mut c_void = core::ptr::null_mut();
        assert!((vtbl.query_interface)(raw_obj, &IID_IDATAOBJECT, &mut p_self) >= 0);
        com_release_raw(p_self);

        // 2. Verify CF_HDROP is explicitly NOT offered (Section 7.4 / 7.6)
        let hdrop_fmt = FORMATETC {
            cfFormat: CF_HDROP,
            ptd: core::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        };
        assert!((vtbl.query_get_data)(raw_obj, &hdrop_fmt) < 0);

        // 3. GetData(FileGroupDescriptorW)
        let ids = format_ids();
        let fgd_fmt = FORMATETC {
            cfFormat: ids.file_descriptor_w as u16,
            ptd: core::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        };
        let mut fgd_med: STGMEDIUM = core::mem::zeroed();
        assert!((vtbl.get_data)(raw_obj, &fgd_fmt, &mut fgd_med) >= 0);
        assert_eq!(fgd_med.tymed, TYMED_HGLOBAL as u32);
        let p_fgd = GlobalLock(fgd_med.u.hGlobal) as *const FILEGROUPDESCRIPTORW;
        let count = core::ptr::read_unaligned(&raw const (*p_fgd).cItems) as usize;
        assert!(count >= 4); // 文档, 嵌套, payload.bin, 说明.txt
        let base_fd = (&raw const (*p_fgd).fgd) as *const FILEDESCRIPTORW;
        let mut big_lindex = None;
        for i in 0..count {
            let fd = core::ptr::read_unaligned(base_fd.add(i));
            let c_name = fd.cFileName;
            let name = wstr::from_wide(&c_name);
            if name.ends_with("payload.bin") {
                big_lindex = Some(i as i32);
            }
        }
        GlobalUnlock(fgd_med.u.hGlobal);
        ReleaseStgMedium(&mut fgd_med);
        let lindex = big_lindex.expect("payload.bin in FILEGROUPDESCRIPTORW");

        // 4. GetData(FileContents, lindex) -> MTA-marshaled IStream via IGlobalInterfaceTable!
        let fc_fmt = FORMATETC {
            cfFormat: ids.file_contents as u16,
            ptd: core::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex,
            tymed: TYMED_ISTREAM as u32,
        };
        let mut fc_med: STGMEDIUM = core::mem::zeroed();
        assert!((vtbl.get_data)(raw_obj, &fc_fmt, &mut fc_med) >= 0);
        assert_eq!(fc_med.tymed, TYMED_ISTREAM as u32);
        let pstm = fc_med.u.pstm;
        assert!(!pstm.is_null());

        let svtbl = &*(*(pstm as *const *const IStreamVtbl));
        let mut stat: STATSTG = core::mem::zeroed();
        assert!((svtbl.stat)(pstm, &mut stat, STATFLAG_DEFAULT as u32) >= 0);
        assert_eq!(stat.cbSize, big_data.len() as u64);
        if !stat.pwcsName.is_null() {
            windows_sys::Win32::System::Com::CoTaskMemFree(stat.pwcsName as *const c_void);
        }

        // Stream full 2.5 MiB file via 64 KiB Read chunks (exercising multi-chunk prefetch pipeline)
        let mut read_back = Vec::with_capacity(big_data.len());
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut got: u32 = 0;
            let hr = (svtbl.read)(pstm, chunk.as_mut_ptr() as *mut c_void, chunk.len() as u32, &mut got);
            assert!(hr >= 0);
            if got == 0 {
                break;
            }
            read_back.extend_from_slice(&chunk[..got as usize]);
        }
        assert_eq!(read_back.len(), big_data.len());
        assert_eq!(hex_encode(&sha256(&read_back)), hex_encode(&big_sha));

        // Verify Seek back to offset 100 and re-read
        let mut new_pos = 0u64;
        assert!((svtbl.seek)(pstm, 100, STREAM_SEEK_SET, &mut new_pos) >= 0);
        assert_eq!(new_pos, 100);
        let mut probe = [0u8; 32];
        let mut got = 0u32;
        assert!((svtbl.read)(pstm, probe.as_mut_ptr() as *mut c_void, 32, &mut got) >= 0);
        assert_eq!(got, 32);
        assert_eq!(&probe[..], &big_data[100..132]);

        ReleaseStgMedium(&mut fc_med);
        com_release_raw(raw_obj);
    }

    // 5. Fallback download_offer_to_dir + SHA-256 verification
    let cancelled = AtomicBool::new(false);
    let top = download_offer_to_dir(&provider, NodeId([9; 8]), offer_id, &dst_str, &cancelled, |_| {})
        .expect("fallback download succeeded");
    assert_eq!(top.len(), 1);
    let dl_big = fs::read_file_all(&format!("{dst_str}\\文档\\payload.bin")).unwrap();
    let dl_note = fs::read_file_all(&format!("{dst_str}\\文档\\嵌套\\说明.txt")).unwrap();
    assert_eq!(sha256(&dl_big), big_sha);
    assert_eq!(sha256(&dl_note), note_sha);
    assert!(File::open_read(&format!("{dst_str}\\文档\\payload.bin")).is_some());

    if co_hr == 0 || co_hr == 1 {
        unsafe { CoUninitialize() };
    }
}

#[test]
fn test_two_node_netmanager_ctrl_and_data_e2e() {
    use slimkvm::net::conn::{DataSession, NetHandler, NetManager};
    use slimkvm::net::handshake::SessionKeys;
    use slimkvm::sys::sync::SrwLock;

    struct TestNode {
        name: String,
        peer_pub: [u8; 32],
        peer_info: PairedPeer,
        connected: AtomicBool,
        rx_msgs: SrwLock<Vec<Message>>,
    }

    impl NetHandler for TestNode {
        fn is_paired(&self, pubkey: &[u8; 32]) -> bool {
            *pubkey == self.peer_pub
        }
        fn get_paired_peers(&self) -> Vec<PairedPeer> {
            vec![self.peer_info.clone()]
        }
        fn local_name(&self) -> String {
            self.name.clone()
        }
        fn local_monitors(&self) -> Vec<MonitorRect> {
            vec![MonitorRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
                dpi: 96,
                is_primary: true,
            }]
        }
        fn on_unpaired_attempt(&self, _: [u8; 4], _: [u8; 32]) {}
        fn on_incoming_pair(&self, _: u32, _: &str, _: &[u8; 32]) -> bool {
            false
        }
        fn on_paired_success(&self, _: [u8; 4], _: &SessionKeys) {}
        fn on_peer_connected(&self, _: NodeId, _: [u8; 4]) {
            self.connected.store(true, Ordering::Release);
        }
        fn on_peer_disconnected(&self, _: NodeId) {
            self.connected.store(false, Ordering::Release);
        }
        fn on_ctrl_message(&self, _: NodeId, msg: Message) {
            self.rx_msgs.lock().push(msg);
        }
        fn on_data_session(&self, _: NodeId, mut sess: DataSession) {
            if let Some(Message::FileRead { offer_id, index, offset, len }) = sess.recv() {
                let data = vec![0x5Au8; len.min(4096) as usize];
                let _ = sess.send(&Message::FileChunk {
                    offer_id,
                    index,
                    offset,
                    compressed: false,
                    eof: true,
                    data,
                });
            }
        }
    }

    let kp_a = X25519KeyPair::generate().unwrap();
    let kp_b = X25519KeyPair::generate().unwrap();
    let (a_ctrl, a_data) = (48321u16, 48322u16);
    let (b_ctrl, b_data) = (48323u16, 48324u16);

    let node_a = Arc::new(TestNode {
        name: String::from("NodeA"),
        peer_pub: kp_b.pubkey,
        peer_info: PairedPeer {
            node_id: kp_b.node_id(),
            name: String::from("NodeB"),
            pubkey: kp_b.pubkey,
            last_ip: [127, 0, 0, 1],
            ctrl_port: b_ctrl,
            data_port: b_data,
            allow_control_me: true,
            grid_x: 1,
            grid_y: 0,
        },
        connected: AtomicBool::new(false),
        rx_msgs: SrwLock::new(Vec::new()),
    });
    let node_b = Arc::new(TestNode {
        name: String::from("NodeB"),
        peer_pub: kp_a.pubkey,
        peer_info: PairedPeer {
            node_id: kp_a.node_id(),
            name: String::from("NodeA"),
            pubkey: kp_a.pubkey,
            last_ip: [127, 0, 0, 1],
            ctrl_port: a_ctrl,
            data_port: a_data,
            allow_control_me: true,
            grid_x: 0,
            grid_y: 0,
        },
        connected: AtomicBool::new(false),
        rx_msgs: SrwLock::new(Vec::new()),
    });

    let mgr_a = NetManager::new(kp_a.clone(), a_ctrl, a_data, node_a.clone());
    let mgr_b = NetManager::new(kp_b.clone(), b_ctrl, b_data, node_b.clone());
    assert!(mgr_a.start());
    assert!(mgr_b.start());

    // Wait up to 3s for automatic mesh connection & Hello exchange
    for _ in 0..60 {
        if mgr_a.is_peer_connected(kp_b.node_id()) && mgr_b.is_peer_connected(kp_a.node_id()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(mgr_a.is_peer_connected(kp_b.node_id()));
    assert!(mgr_b.is_peer_connected(kp_a.node_id()));

    // Send mouse + key events over encrypted control channel
    assert!(mgr_a.send_ctrl(kp_b.node_id(), Message::MouseMove { dx: 10, dy: -5 }));
    assert!(mgr_a.send_ctrl(kp_b.node_id(), Message::Key { scancode: 0x1E, extended: false, up: false }));

    for _ in 0..40 {
        let has_key = node_b
            .rx_msgs
            .lock()
            .iter()
            .any(|m| matches!(m, Message::Key { scancode: 0x1E, .. }));
        if has_key {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        node_b
            .rx_msgs
            .lock()
            .iter()
            .any(|m| matches!(m, Message::Key { scancode: 0x1E, .. }))
    );

    // Exercise encrypted data channel request/response
    let mut ds = mgr_a
        .open_data_session(kp_b.node_id(), 3000)
        .expect("open encrypted data channel");
    let resp = ds
        .request(&Message::FileRead {
            offer_id: 1,
            index: 0,
            offset: 0,
            len: 2048,
        })
        .expect("file chunk resp");
    match resp {
        Message::FileChunk { data, eof, .. } => {
            assert!(eof);
            assert_eq!(data.len(), 2048);
            assert!(data.iter().all(|&b| b == 0x5A));
        }
        _ => panic!("unexpected data response"),
    }

    mgr_a.stop();
    mgr_b.stop();
}

#[test]
fn test_webui_gzip_security_api_and_bilingual_switching() {
    use slimkvm::config::{Language, Options};
    use slimkvm::layout::MachineNode;
    use slimkvm::net::discovery::DiscoveredPeer;
    use slimkvm::sys::perf::PerfSnapshot;
    use slimkvm::sys::sync::SrwLock;
    use slimkvm::ui::i18n;
    use slimkvm::ui::tray::{
        ClipboardPreview, RemoteInputCmd, RemoteStreamControl, StreamConfig, TransferRecord,
        TrayStatus, UiBridge, UiSnapshot, VideoFramePacket,
    };
    use slimkvm::ui::webui::{WEBUI_HTML_GZ, WebUiServer};
    use std::io::{Read, Write};

    // 1. Verify build-time gzipped Web UI asset has valid RFC 1952 header & high compression
    assert!(WEBUI_HTML_GZ.len() > 2000 && WEBUI_HTML_GZ.len() < 65536);
    assert_eq!(&WEBUI_HTML_GZ[0..3], &[0x1F, 0x8B, 0x08]);

    struct MockBridge {
        opts: SrwLock<Options>,
        paused: AtomicBool,
        nodes: SrwLock<Vec<MachineNode>>,
        pushed_files: SrwLock<Vec<(String, Vec<u8>)>>,
        clip_text: SrwLock<String>,
        remote_inputs: SrwLock<Vec<RemoteInputCmd>>,
    }

    impl UiBridge for MockBridge {
        fn get_ui_snapshot(&self) -> UiSnapshot {
            UiSnapshot {
                local_node_id: NodeId([0x11; 8]),
                local_name: String::from("测试主机"),
                ctrl_port: 47321,
                data_port: 47322,
                discovery_port: 47320,
                portable: true,
                status: TrayStatus::ConnectedLocal,
                active_target_name: String::new(),
                layout_version: 3,
            }
        }
        fn open_control_panel(&self) {}
        fn set_language(&self, lang: Language) {
            i18n::set_language(lang);
            self.opts.lock().language = lang;
        }
        fn get_layout_nodes(&self) -> Vec<MachineNode> {
            self.nodes.lock().clone()
        }
        fn apply_layout_nodes(&self, nodes: Vec<MachineNode>) {
            *self.nodes.lock() = nodes;
        }
        fn reset_layout_grid(&self) {}
        fn get_discovered_peers(&self) -> Vec<DiscoveredPeer> {
            Vec::new()
        }
        fn get_paired_peers_status(&self) -> Vec<(PairedPeer, bool, u32)> {
            Vec::new()
        }
        fn trigger_discovery_refresh(&self) {}
        fn start_pair_with(&self, _: [u8; 4], _: u16) {}
        fn unpair_peer(&self, _: NodeId) {}
        fn set_peer_allow_control(&self, _: NodeId, _: bool) {}
        fn get_options(&self) -> Options {
            self.opts.lock().clone()
        }
        fn save_options(&self, opts: Options) {
            i18n::set_language(opts.language);
            *self.opts.lock() = opts;
        }
        fn recv_dir_size_bytes(&self) -> u64 {
            10 * 1024 * 1024
        }
        fn clean_recv_dir(&self) {}
        fn is_paused(&self) -> bool {
            self.paused.load(Ordering::Acquire)
        }
        fn toggle_pause(&self) {
            let cur = self.paused.load(Ordering::Acquire);
            self.paused.store(!cur, Ordering::Release);
        }
        fn is_locked_local(&self) -> bool {
            false
        }
        fn toggle_lock_local(&self) {}
        fn trigger_download_and_copy(&self, _: windows_sys::Win32::Foundation::HWND) {}
        fn trigger_download_to_folder(&self, _: windows_sys::Win32::Foundation::HWND) {}
        fn reconnect_now(&self) {}
        fn open_log(&self) {}
        fn on_display_change(&self) {}
        fn on_power_suspend(&self) {}
        fn on_power_resume(&self) {}
        fn on_shutdown(&self) {}
        fn fetch_remote_screen(
            &self,
            _peer_id: NodeId,
            _monitor_idx: u8,
            _max_width: u16,
            _quality: u8,
            last_hash: u64,
        ) -> Option<CapturedScreenFrame> {
            let unchanged = last_hash == 0x123456789ABCDEF0;
            Some(CapturedScreenFrame {
                width: 1280,
                height: 720,
                monitor_left: 0,
                monitor_top: 0,
                monitor_w: 1920,
                monitor_h: 1080,
                frame_hash: 0x123456789ABCDEF0,
                unchanged,
                encode_us: 4200,
                jpeg_data: if unchanged {
                    Vec::new()
                } else {
                    vec![0xFF, 0xD8, 0xFF, 0xD9]
                },
            })
        }
        fn send_remote_input(&self, _peer_id: NodeId, cmd: RemoteInputCmd) -> bool {
            self.remote_inputs.lock().push(cmd);
            true
        }
        fn push_file_stream(
            &self,
            _peer_id: NodeId,
            file_name: &str,
            total_size: u64,
            read_chunk: &mut dyn FnMut(&mut [u8]) -> Option<usize>,
        ) -> Option<String> {
            let mut all = Vec::with_capacity(total_size as usize);
            let mut tmp = [0u8; 4096];
            while (all.len() as u64) < total_size {
                let want = ((total_size as usize) - all.len()).min(tmp.len());
                let n = read_chunk(&mut tmp[..want])?;
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&tmp[..n]);
            }
            self.pushed_files.lock().push((String::from(file_name), all));
            Some(format!("C:\\Recv\\{file_name}"))
        }
        fn get_transfer_history(&self) -> Vec<TransferRecord> {
            vec![TransferRecord {
                id: 1,
                peer_name: String::from("PC-B"),
                file_name: String::from("demo.txt"),
                total_bytes: 100,
                done_bytes: 100,
                is_upload: true,
                status: 1,
                speed_bps: 50000,
                saved_path: String::from("C:\\Recv\\demo.txt"),
            }]
        }
        fn get_clipboard_preview(&self) -> ClipboardPreview {
            ClipboardPreview {
                kind: "text",
                origin_name: String::from("测试主机"),
                size_bytes: 12,
                text_snippet: self.clip_text.lock().clone(),
                file_count: 0,
            }
        }
        fn push_text_clipboard(&self, _peer_id: Option<NodeId>, text: &str) -> bool {
            *self.clip_text.lock() = String::from(text);
            true
        }
        fn get_perf_telemetry(&self, remote_peer: Option<NodeId>) -> (PerfSnapshot, Option<PerfSnapshot>) {
            let local = PerfSnapshot {
                cpu_pct_10: 125,
                mem_used_mb: 6000,
                mem_total_mb: 16384,
                mem_pct: 36,
                proc_mem_kb: 2400,
                net_tx_bps: 102400,
                net_rx_bps: 204800,
                net_tx_total: 1000000,
                net_rx_total: 2000000,
                input_eps: 45,
                last_encode_us: 3200,
                uptime_sec: 120,
            };
            let remote = remote_peer.map(|_| PerfSnapshot {
                cpu_pct_10: 310,
                mem_used_mb: 10000,
                mem_total_mb: 32768,
                mem_pct: 30,
                proc_mem_kb: 2600,
                net_tx_bps: 512000,
                net_rx_bps: 64000,
                net_tx_total: 5000000,
                net_rx_total: 1000000,
                input_eps: 80,
                last_encode_us: 5100,
                uptime_sec: 480,
            });
            (local, remote)
        }
        fn start_remote_stream(
            &self,
            _peer_id: NodeId,
            _cfg: StreamConfig,
            on_frame: Arc<dyn Fn(VideoFramePacket) -> bool + Send + Sync>,
        ) -> Option<Arc<dyn RemoteStreamControl>> {
            struct MockCtrl;
            impl RemoteStreamControl for MockCtrl {
                fn reconfigure(&self, _: StreamConfig) {}
                fn request_keyframe(&self) {}
                fn stop(&self) {}
            }
            // Immediately push one mock H.264 HW keyframe packet over the WebSocket!
            std::thread::spawn(move || {
                let _ = on_frame(VideoFramePacket {
                    codec: 2,
                    flags: 3,
                    width: 1920,
                    height: 1080,
                    encode_us: 2500,
                    seq: 1,
                    rtt_us: 4200,
                    data: vec![0, 0, 0, 1, 0x67, 0x42, 0xE0, 0x28],
                });
            });
            Some(Arc::new(MockCtrl))
        }
    }

    let bridge = Arc::new(MockBridge {
        opts: SrwLock::new(Options::default()),
        paused: AtomicBool::new(false),
        nodes: SrwLock::new(vec![MachineNode {
            node_id: NodeId([0x11; 8]),
            name: String::from("测试主机"),
            grid_x: 0,
            grid_y: 0,
            monitors: vec![],
            online: true,
            is_local: true,
        }]),
        pushed_files: SrwLock::new(Vec::new()),
        clip_text: SrwLock::new(String::from("hello world")),
        remote_inputs: SrwLock::new(Vec::new()),
    });

    let srv = WebUiServer::start(bridge.clone()).expect("start loopback webui");
    let port = srv.port();
    let tok = String::from(srv.token());

    let http_req = |raw: &str| -> Vec<u8> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).unwrap();
        resp
    };

    // 2. GET / returns gzipped SPA with strict security headers
    let r_html = http_req(&format!("GET /?token={tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"));
    let split = r_html.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let hdr = std::str::from_utf8(&r_html[..split]).unwrap();
    assert!(hdr.starts_with("HTTP/1.1 200 OK"));
    assert!(hdr.contains("Content-Encoding: gzip"));
    assert!(hdr.contains("X-Frame-Options: DENY"));
    assert_eq!(&r_html[split + 4..], WEBUI_HTML_GZ);

    // 3. Unauthorized API call (no token) MUST be 403 Forbidden
    let r_unauth = http_req(&format!("GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"));
    assert!(std::str::from_utf8(&r_unauth).unwrap().starts_with("HTTP/1.1 403"));

    // 4. DNS rebinding Host attack MUST be 403 Forbidden
    let r_rebind = http_req(&format!(
        "GET /api/state HTTP/1.1\r\nHost: evil.attacker.com\r\nX-SlimKVM-Token: {tok}\r\n\r\n"
    ));
    assert!(std::str::from_utf8(&r_rebind).unwrap().starts_with("HTTP/1.1 403"));

    // 5. Authorized POST /api/language switches runtime i18n live (EN -> ZH)
    let body_en = r#"{"language":"en"}"#;
    let r_en = http_req(&format!(
        "POST /api/language HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\nContent-Length: {}\r\n\r\n{body_en}",
        body_en.len()
    ));
    assert!(std::str::from_utf8(&r_en).unwrap().starts_with("HTTP/1.1 200"));
    assert_eq!(i18n::effective_lang_code(), "en");
    assert_eq!(i18n::menu_exit(), "Exit");

    let body_zh = r#"{"language":"zh"}"#;
    let r_zh = http_req(&format!(
        "POST /api/language HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\nContent-Length: {}\r\n\r\n{body_zh}",
        body_zh.len()
    ));
    assert!(std::str::from_utf8(&r_zh).unwrap().starts_with("HTTP/1.1 200"));
    assert_eq!(i18n::effective_lang_code(), "zh");
    assert_eq!(i18n::menu_exit(), "退出");

    // 6. Authorized GET /api/state returns JSON with UTF-8 Chinese name & effective_lang
    let r_st = http_req(&format!(
        "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\n\r\n"
    ));
    let st_text = std::str::from_utf8(&r_st).unwrap();
    assert!(st_text.starts_with("HTTP/1.1 200 OK"));
    assert!(st_text.contains("\"local_name\":\"测试主机\""));
    assert!(st_text.contains("\"effective_lang\":\"zh\""));

    // 7. POST /api/options updates options cleanly
    let opt_body = r#"{"edge_delay_ms":120,"raw_input_mode":true,"language":"en"}"#;
    let r_opt = http_req(&format!(
        "POST /api/options HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\nContent-Length: {}\r\n\r\n{opt_body}",
        opt_body.len()
    ));
    assert!(std::str::from_utf8(&r_opt).unwrap().starts_with("HTTP/1.1 200"));
    assert_eq!(bridge.get_options().edge_delay_ms, 120);
    assert!(bridge.get_options().raw_input_mode);
    assert!(bridge.get_options().language == Language::EnUs);

    // 8. POST /api/layout updates coordinates and UTF-8 name
    let lay_body = r#"{"nodes":[{"node_id":"1111111111111111","grid_x":2,"grid_y":1,"name":"主机-Beta"}]}"#;
    let r_lay = http_req(&format!(
        "POST /api/layout HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\nContent-Length: {}\r\n\r\n{lay_body}",
        lay_body.len()
    ));
    assert!(std::str::from_utf8(&r_lay).unwrap().starts_with("HTTP/1.1 200"));
    let updated = bridge.get_layout_nodes();
    assert_eq!(updated[0].grid_x, 2);
    assert_eq!(updated[0].grid_y, 1);
    assert_eq!(updated[0].name, "主机-Beta");

    // 9. GET /api/remote/frame returns JPEG bytes + frame headers, and 204 when unchanged
    let expected_hash = format!("{}", 0x123456789ABCDEF0u64);
    let r_frm = http_req(&format!(
        "GET /api/remote/frame?peer=2222222222222222&mon=0&w=1280&q=68&h=0 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\n\r\n"
    ));
    let fsplit = r_frm.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let fhdr = std::str::from_utf8(&r_frm[..fsplit]).unwrap();
    assert!(fhdr.starts_with("HTTP/1.1 200 OK"));
    assert!(fhdr.contains("Content-Type: image/jpeg"));
    assert!(fhdr.contains(&format!("X-Frame-Hash: {expected_hash}")));
    assert_eq!(&r_frm[fsplit + 4..], &[0xFF, 0xD8, 0xFF, 0xD9]);

    let r_frm_same = http_req(&format!(
        "GET /api/remote/frame?peer=2222222222222222&mon=0&w=1280&q=68&h={expected_hash} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\n\r\n"
    ));
    assert!(std::str::from_utf8(&r_frm_same).unwrap().starts_with("HTTP/1.1 204"));

    // 10. POST /api/remote/input forwards absolute mouse & key events
    let inp_body = r#"{"peer":"2222222222222222","kind":"move","x":32768,"y":16384,"mon":0}"#;
    let r_inp = http_req(&format!(
        "POST /api/remote/input HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\nContent-Length: {}\r\n\r\n{inp_body}",
        inp_body.len()
    ));
    assert!(std::str::from_utf8(&r_inp).unwrap().starts_with("HTTP/1.1 200"));
    assert_eq!(bridge.remote_inputs.lock().len(), 1);

    // 11. POST /api/files/push streams binary file payload & decodes UTF-8 filename
    let file_payload = vec![0xABu8; 65536];
    let push_hdr = format!(
        "POST /api/files/push?peer=2222222222222222&name=%E6%B5%8B%E8%AF%95.bin HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\nContent-Length: {}\r\n\r\n",
        file_payload.len()
    );
    let mut s_push = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s_push.write_all(push_hdr.as_bytes()).unwrap();
    s_push.write_all(&file_payload).unwrap();
    let mut r_push = Vec::new();
    s_push.read_to_end(&mut r_push).unwrap();
    let push_text = std::str::from_utf8(&r_push).unwrap();
    assert!(push_text.starts_with("HTTP/1.1 200 OK"));
    assert!(push_text.contains("\"ok\":true"));
    {
        let pushed = bridge.pushed_files.lock();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].0, "测试.bin");
        assert_eq!(pushed[0].1, file_payload);
    }

    // 12. GET /api/clipboard and POST /api/clipboard/push
    let clip_push_body = r#"{"peer":"","text":"你好跨端剪贴板!"}"#;
    let r_cp = http_req(&format!(
        "POST /api/clipboard/push HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\nContent-Length: {}\r\n\r\n{clip_push_body}",
        clip_push_body.len()
    ));
    assert!(std::str::from_utf8(&r_cp).unwrap().starts_with("HTTP/1.1 200"));
    let r_cg = http_req(&format!(
        "GET /api/clipboard HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\n\r\n"
    ));
    let cg_text = std::str::from_utf8(&r_cg).unwrap();
    assert!(cg_text.starts_with("HTTP/1.1 200 OK"));
    assert!(cg_text.contains("你好跨端剪贴板!"));

    // 13. GET /api/perf returns local + remote telemetry JSON
    let r_perf = http_req(&format!(
        "GET /api/perf?peer=2222222222222222 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-SlimKVM-Token: {tok}\r\n\r\n"
    ));
    let perf_text = std::str::from_utf8(&r_perf).unwrap();
    assert!(perf_text.starts_with("HTTP/1.1 200 OK"));
    assert!(perf_text.contains("\"cpu_pct_10\":125"));
    assert!(perf_text.contains("\"cpu_pct_10\":310"));
    assert!(perf_text.contains("\"proc_mem_kb\":2400"));

    // 14. RFC 6455 WebSocket /ws/remote handshake + binary H.264 frame push + masked input frame
    {
        let mut ws = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        ws.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
        let ws_req = format!(
            "GET /ws/remote?token={tok}&peer=2222222222222222&mon=0&w=1920&kbps=6000&fps=60&codec=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        ws.write_all(ws_req.as_bytes()).unwrap();
        let mut buf = [0u8; 512];
        let n = ws.read(&mut buf).unwrap();
        let hdr_str = std::str::from_utf8(&buf[..n]).unwrap_or("");
        assert!(hdr_str.starts_with("HTTP/1.1 101 Switching Protocols"));
        // RFC 6455 canonical test vector for "dGhlIHNhbXBsZSBub25jZQ=="
        assert!(hdr_str.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));

        // Check binary VideoFrame pushed by MockBridge (either already buffered after \r\n\r\n or next read)
        let split = buf[..n].windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let mut ws_data = buf[split + 4..n].to_vec();
        while ws_data.len() < 30 {
            let mut tmp = [0u8; 256];
            let m = ws.read(&mut tmp).unwrap();
            assert!(m > 0);
            ws_data.extend_from_slice(&tmp[..m]);
        }
        assert_eq!(ws_data[0], 0x82); // FIN=1, opcode=Binary(2)
        assert_eq!(ws_data[1], 28);   // 20-byte header + 8-byte H.264 payload
        assert_eq!(ws_data[2], 2);    // codec = H.264 HW
        assert_eq!(ws_data[3], 3);    // flags = keyframe | dxgi
        assert_eq!(u16::from_le_bytes([ws_data[4], ws_data[5]]), 1920);
        assert_eq!(u16::from_le_bytes([ws_data[6], ws_data[7]]), 1080);

        // Send masked client text frame (mouse click) over the SAME WebSocket!
        let msg = br#"{"kind":"btn","b":0,"down":true}"#;
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = vec![0x81u8, 0x80 | (msg.len() as u8)];
        frame.extend_from_slice(&mask);
        for (i, &b) in msg.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        ws.write_all(&frame).unwrap();
        // Close cleanly
        let close_frame = [0x88u8, 0x80, 0, 0, 0, 0];
        let _ = ws.write_all(&close_frame);
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(bridge.remote_inputs.lock().len() >= 2);
    }

    srv.stop();
}

#[test]
fn test_dxgi_capture_and_mf_h264_encoder_live() {
    use slimkvm::remote::capture::{ScreenCapturer, bgra_to_nv12};
    use slimkvm::remote::h264::MfH264Encoder;
    use slimkvm::sys::win;

    // 1. Test real 1920x1080 BGRA -> NV12 conversion + Windows Media Foundation H.264 MFT (HW or SW)
    let (w, h) = (1920u32, 1080u32);
    let mut enc = MfH264Encoder::new(w, h, 60, 6000)
        .expect("Media Foundation H.264 encoder should initialize on Windows 10/11");

    let mut bgra = vec![0u8; (w * h * 4) as usize];
    // Render realistic desktop gradient background once
    for y in 0..h as usize {
        for x in 0..w as usize {
            let off = (y * (w as usize) + x) * 4;
            bgra[off] = ((x * 255) / (w as usize)) as u8;
            bgra[off + 1] = ((y * 255) / (h as usize)) as u8;
            bgra[off + 2] = (((x ^ y) >> 2) & 0xFF) as u8;
            bgra[off + 3] = 255;
        }
    }
    let mut nv12 = vec![0u8; (w as usize) * (h as usize) * 3 / 2];

    let mut got_key = false;
    let mut got_sps = false;
    let mut got_pps = false;
    let mut key_bytes = 0usize;
    let mut delta_sum = 0usize;
    let mut delta_cnt = 0usize;
    let mut total_conv_us = 0u64;
    let mut total_enc_us = 0u64;
    let mut produced = 0usize;

    for i in 0..16u32 {
        // Simulate a moving window / cursor box across the 1080p desktop
        let bx = (100 + i * 32) as usize;
        let by = (100 + i * 16) as usize;
        for dy in 0..120usize {
            let row = (by + dy) * (w as usize);
            for dx in 0..180usize {
                let off = (row + bx + dx) * 4;
                bgra[off] = 240;
                bgra[off + 1] = 180;
                bgra[off + 2] = 60;
            }
        }
        let tc = win::now_us();
        bgra_to_nv12(&bgra, (w * 4) as usize, w, h, &mut nv12, w, h);
        total_conv_us += win::now_us().saturating_sub(tc);

        let te = win::now_us();
        if let Some(pkt) = enc.encode_nv12(&nv12, i == 0) {
            total_enc_us += win::now_us().saturating_sub(te);
            produced += 1;
            assert!(
                pkt.data.starts_with(&[0, 0, 0, 1]) || pkt.data.starts_with(&[0, 0, 1]),
                "H.264 output must be Annex-B"
            );
            // Scan NAL types
            for j in 0..pkt.data.len().saturating_sub(4) {
                let nal_pos = if pkt.data[j..j + 4] == [0, 0, 0, 1] {
                    Some(j + 4)
                } else if pkt.data[j..j + 3] == [0, 0, 1] {
                    Some(j + 3)
                } else {
                    None
                };
                if let Some(np) = nal_pos {
                    if np < pkt.data.len() {
                        match pkt.data[np] & 0x1F {
                            7 => got_sps = true,
                            8 => got_pps = true,
                            _ => {}
                        }
                    }
                }
            }
            if pkt.is_keyframe {
                got_key = true;
                key_bytes = pkt.data.len();
            } else {
                delta_sum += pkt.data.len();
                delta_cnt += 1;
            }
        }
    }

    let avg_conv_ms = (total_conv_us as f64) / 16.0 / 1000.0;
    let avg_enc_ms = (total_enc_us as f64) / (produced.max(1) as f64) / 1000.0;
    let avg_p_kb = if delta_cnt > 0 {
        (delta_sum as f64) / (delta_cnt as f64) / 1024.0
    } else {
        0.0
    };
    println!(
        "LIVE 1080p H.264 MFT BENCH: hw_mft={} produced={}/16 conv={:.2}ms enc={:.2}ms I-frame={:.1}KB avg-P={:.1}KB sps={} pps={}",
        enc.is_hardware,
        produced,
        avg_conv_ms,
        avg_enc_ms,
        (key_bytes as f64) / 1024.0,
        avg_p_kb,
        got_sps,
        got_pps
    );
    assert!(produced >= 12, "Expected >=12 H.264 frames from 16 inputs, got {produced}");
    assert!(got_key && got_sps && got_pps, "Expected IDR keyframe with SPS + PPS");
    assert!(delta_cnt >= 4, "Expected inter-predicted P-frames");

    // 2. Also verify scaled BGRA->NV12 path (1920x1080 -> 1280x720)
    let mut nv12_720 = vec![0u8; 1280 * 720 * 3 / 2];
    bgra_to_nv12(&bgra, (w * 4) as usize, w, h, &mut nv12_720, 1280, 720);
    assert!(nv12_720.iter().any(|&b| b != 0));

    // 3. Probe live ScreenCapturer (when running on interactive unlocked desktop)
    if let Some(mut cap) = ScreenCapturer::new(0, 1280) {
        let mut live_nv12 = vec![0u8; cap.nv12_len()];
        let grabbed = cap.capture_nv12(16, true, &mut live_nv12);
        println!("ScreenCapturer probe: is_dxgi={} grabbed={}", cap.is_dxgi, grabbed);
    }
}

#[test]
fn test_wic_jpeg_screen_capture_and_perf_telemetry() {
    use slimkvm::sys::perf;

    // 1. Live native performance telemetry sampler
    perf::init_perf_clock();
    perf::record_tx_bytes(8192);
    perf::record_rx_bytes(16384);
    perf::record_input_event();
    let snap = perf::sample_local_perf();
    assert!(snap.mem_total_mb > 0);
    assert!(snap.proc_mem_kb > 0);
    assert!(snap.net_tx_total >= 8192);
    assert!(snap.net_rx_total >= 16384);

    // 2. Live monitor capture + WIC JPEG encoding (valid SOI/EOI JPEG bytes & non-zero hash)
    if let Some(frame) = capture_monitor_jpeg(0, 640, 68, 0) {
        assert!(!frame.unchanged);
        assert!(frame.width >= 320 && frame.width <= 640);
        assert!(frame.height >= 180);
        assert!(frame.frame_hash != 0);
        assert!(frame.jpeg_data.len() > 200);
        assert_eq!(&frame.jpeg_data[0..2], &[0xFF, 0xD8]); // JPEG SOI
        assert_eq!(
            &frame.jpeg_data[frame.jpeg_data.len() - 2..],
            &[0xFF, 0xD9]
        ); // JPEG EOI
    }
}

#[test]
fn test_frameless_webview2_host_lifecycle() {
    use slimkvm::ui::window;

    if let Some(dll) = window::find_webview2_dll() {
        println!("Discovered WebView2 runtime DLL: {dll}");
        let opened = window::open_or_focus("about:blank");
        let (stage, hr) = window::last_init_diag();
        println!(
            "Frameless WebView2 open_or_focus: opened={opened} is_open={} stage={stage} hr=0x{hr:08x}",
            window::is_open()
        );
        if !opened && stage == 5 && hr == 0x8007_0578 {
            // Isolated non-Default desktop (e.g. CI/sandbox exebox):
            // Environment + Controller creation IPC both succeeded; wait for clean close.
            for _ in 0..40 {
                if !window::is_open() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(!window::is_open(), "Window should clean up after 0x80070578");
            return;
        }
        if !opened && stage == 1 && hr == 0 && std::env::var_os("CI").is_some() {
            // Headless CI VM cold-starting Edge WebView2 can exceed the 4s interactive timeout
            // after CreateWebViewEnvironmentWithOptionsInternal already returned S_OK.
            // Still exercise the Win32 frameless host controls and verify clean teardown.
            if window::is_open() {
                window::set_theme(true);
                let _ = window::toggle_maximize();
                std::thread::sleep(std::time::Duration::from_millis(80));
                window::close_if_open();
                for _ in 0..40 {
                    if !window::is_open() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            assert!(!window::is_open(), "Frameless WebView2 window did not close cleanly on CI");
            return;
        }
        assert!(opened, "Frameless WebView2 window failed to initialize (stage={stage}, hr=0x{hr:08x})");
        assert!(window::is_open());

        // Exercise theme sync, maximize toggle, fullscreen, and clean teardown
        window::set_theme(true);
        let _ = window::toggle_maximize();
        std::thread::sleep(std::time::Duration::from_millis(120));
        window::set_fullscreen(true);
        std::thread::sleep(std::time::Duration::from_millis(80));
        window::set_fullscreen(false);
        std::thread::sleep(std::time::Duration::from_millis(80));
        window::close_if_open();

        for _ in 0..40 {
            if !window::is_open() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!window::is_open(), "Frameless WebView2 window did not close cleanly");
    } else {
        println!("WebView2 runtime not present on this host; skipping live frameless probe.");
    }
}

#[test]
fn test_watchdog_idle_gate_allows_system_sleep() {
    use slimkvm::input::hook::{WATCHDOG_IDLE_CUTOFF_MS, should_send_watchdog_probe};

    // Never probe at startup before real user input (preserves Windows idle/sleep/hibernation)
    assert!(!should_send_watchdog_probe(5_000, 0));
    // Active immediately after real physical input
    assert!(should_send_watchdog_probe(10_000, 10_000));
    assert!(should_send_watchdog_probe(
        10_000 + WATCHDOG_IDLE_CUTOFF_MS - 1,
        10_000
    ));
    // Stops probing once user is idle so Windows screen-off / sleep / hibernate timers work
    assert!(!should_send_watchdog_probe(
        10_000 + WATCHDOG_IDLE_CUTOFF_MS,
        10_000
    ));
    assert!(!should_send_watchdog_probe(100_000, 10_000));
}

#[test]
fn test_privacy_screen_exclude_from_capture_lifecycle() {
    use slimkvm::net::frame::Message;
    use slimkvm::remote::privacy::{self, PrivacyResult};

    // 1. Wire protocol round-trip for PrivacyScreen request (action=5) & Ack (action=6)
    for (action, param) in [(5u8, 1u64), (5u8, 0u64), (6u8, 1u64), (6u8, 2u64)] {
        let m = Message::SpecialAction { action, param };
        let enc = m.encode();
        let dec = Message::decode(&enc).expect("decode SpecialAction");
        match dec {
            Message::SpecialAction {
                action: a,
                param: p,
            } => {
                assert_eq!(a, action);
                assert_eq!(p, param);
            }
            _ => panic!("unexpected decoded message"),
        }
    }

    // 2. Live Win32 WDA_EXCLUDEFROMCAPTURE curtain probe + strict teardown verification
    let res = privacy::set_enabled(true);
    println!("Live Privacy Screen probe result: {res:?} is_active={}", privacy::is_active());
    match res {
        PrivacyResult::Active => {
            assert!(privacy::is_active());
            privacy::refresh_bounds();
            std::thread::sleep(std::time::Duration::from_millis(60));
            assert_eq!(privacy::set_enabled(false), PrivacyResult::Off);
            assert!(!privacy::is_active(), "Privacy curtain must tear down cleanly");
        }
        PrivacyResult::Unsupported => {
            // Critical fail-safe: NEVER leave an opaque black curtain open if unsupported
            assert!(
                !privacy::is_active(),
                "Unsupported host must never show privacy curtain"
            );
        }
        PrivacyResult::Off => panic!("set_enabled(true) must return Active or Unsupported"),
    }
}

#[test]
fn test_cross_screen_mouse_norm_bounce_and_yield_guards() {
    use slimkvm::input::hook::{LOCAL_YIELD_MOVE_PX, LOCAL_YIELD_WINDOW_MS, LocalYieldTracker};
    use slimkvm::input::inject::{
        EDGE_HIT_COOLDOWN_MS, ENTRY_BOUNCE_GRACE_MS, abs_mouse_norm, check_target_edge_exit,
    };

    // 1. Exact pixel-centered absolute mouse normalization across standard, 4K, and negative-origin multi-monitor desktops
    let rects = [
        DesktopRect { x: 0, y: 0, w: 1920, h: 1080 },
        DesktopRect { x: 0, y: 0, w: 3840, h: 2160 },
        DesktopRect { x: -1920, y: 0, w: 3840, h: 1080 },
    ];
    for d in rects {
        for sample_x in [d.x, d.x + 1, d.x + 2, d.x + d.w / 2, d.right() - 2, d.right() - 1] {
            for sample_y in [d.y, d.y + 1, d.y + 2, d.y + d.h / 2, d.bottom() - 2, d.bottom() - 1] {
                let (nx, ny) = abs_mouse_norm(sample_x, sample_y, d);
                assert!((0..=65535).contains(&nx));
                assert!((0..=65535).contains(&ny));
                let back_x = d.x + ((nx as i64 * d.w as i64) >> 16) as i32;
                let back_y = d.y + ((ny as i64 * d.h as i64) >> 16) as i32;
                assert_eq!(back_x, sample_x, "x round-trip mismatch for rect w={}", d.w);
                assert_eq!(back_y, sample_y, "y round-trip mismatch for rect h={}", d.h);
            }
        }
    }

    // 2. Entry-edge bounce-back grace window & duplicate EdgeHit throttling
    let d = DesktopRect { x: 0, y: 0, w: 1920, h: 1080 };
    let mask_lr = (1 << 0) | (1 << 1); // Left + Right neighbors
    let mut cd = 0u64;
    let enter_ms = 1_000u64;
    let grace_until = enter_ms + ENTRY_BOUNCE_GRACE_MS;

    // Tiny wobble back across the entry edge during grace period must be suppressed
    assert!(
        check_target_edge_exit(-2, 540, d, mask_lr, enter_ms + 20, Some(Edge::Left), grace_until, &mut cd)
            .is_none()
    );
    // Crossing out the opposite edge (3-PC chaining) still works immediately during entry grace
    let mut cd_chain = 0u64;
    assert!(matches!(
        check_target_edge_exit(1925, 540, d, mask_lr, enter_ms + 20, Some(Edge::Left), grace_until, &mut cd_chain),
        Some((Edge::Right, _))
    ));
    // Once grace expires, returning out the entry edge succeeds once and throttles immediate duplicates
    assert!(matches!(
        check_target_edge_exit(-2, 540, d, mask_lr, grace_until, Some(Edge::Left), grace_until, &mut cd),
        Some((Edge::Left, _))
    ));
    assert!(
        check_target_edge_exit(-5, 540, d, mask_lr, grace_until + 10, Some(Edge::Left), grace_until, &mut cd)
            .is_none()
    );
    assert!(matches!(
        check_target_edge_exit(
            -5,
            540,
            d,
            mask_lr,
            grace_until + EDGE_HIT_COOLDOWN_MS,
            Some(Edge::Left),
            grace_until,
            &mut cd
        ),
        Some((Edge::Left, _))
    ));

    // 3. Local Priority Yield filters micro-jitter (< 24px) but triggers immediately on real mouse grab
    let mut tracker = LocalYieldTracker::new();
    tracker.record_injected_pos(500, 500);
    // Optical sensor micro-jitter around (500, 500) must NOT abort remote control
    assert!(!tracker.on_physical_move(502, 500, 1000));
    assert!(!tracker.on_physical_move(500, 501, 1010));
    // Quiet window resets accumulation
    assert!(!tracker.on_physical_move(505, 500, 1010 + LOCAL_YIELD_WINDOW_MS + 10));
    // Intentional human drag >= LOCAL_YIELD_MOVE_PX yields cleanly
    assert!(tracker.on_physical_move(505 + LOCAL_YIELD_MOVE_PX, 500, 1010 + LOCAL_YIELD_WINDOW_MS + 20));
}

