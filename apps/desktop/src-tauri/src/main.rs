#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod updater;

use serde::Serialize;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use windows_sys::Win32::System::Ole::{OleInitialize, OleSetClipboard, OleUninitialize};
use windows_sys::Win32::UI::Controls::{
    ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES, ICC_TAB_CLASSES, INITCOMMONCONTROLSEX,
    InitCommonControlsEx,
};

use slimkvm::sys::net::wsa_init;
use slimkvm::sys::sync::NamedMutex;
use slimkvm::ui::tray::notify_existing_instance;

static TAURI_APP: OnceLock<AppHandle> = OnceLock::new();
static APP_QUITTING: AtomicBool = AtomicBool::new(false);

#[derive(Serialize)]
struct BackendInfo {
    base_url: String,
    ws_url: String,
    token: String,
    ready: bool,
}

#[tauri::command]
fn get_backend_info() -> BackendInfo {
    if let Some((port, token)) = slimkvm::ui::webui::get_active_server_info() {
        BackendInfo {
            base_url: format!("http://127.0.0.1:{port}"),
            ws_url: format!("ws://127.0.0.1:{port}"),
            token,
            ready: true,
        }
    } else {
        BackendInfo {
            base_url: String::new(),
            ws_url: String::new(),
            token: String::new(),
            ready: false,
        }
    }
}

#[tauri::command]
fn get_app_version() -> String {
    updater::current_version().to_string()
}

#[tauri::command]
async fn check_for_update() -> Result<updater::UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(updater::check_latest_sync)
        .await
        .map_err(|e| format!("Update check task failed: {e}"))?
}

#[tauri::command]
async fn perform_update(app: AppHandle, info: updater::UpdateInfo) -> Result<(), String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || updater::run_update_sync(&handle, info))
        .await
        .map_err(|e| format!("Update task failed: {e}"))??;

    // Exit cleanly on a short delay so IPC response delivers before file replacement
    let exit_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(350));
        APP_QUITTING.store(true, Ordering::Release);
        exit_handle.exit(0);
    });
    Ok(())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    updater::open_github_url(&url)
}

fn open_or_focus_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return;
    }

    let _ = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("SlimKVM")
        .inner_size(1080.0, 720.0)
        .min_inner_size(740.0, 520.0)
        .center()
        .decorations(false)
        .shadow(true)
        .resizable(true)
        .build();
}

fn on_slimkvm_open_panel() {
    if let Some(app) = TAURI_APP.get() {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            open_or_focus_main_window(&handle);
        });
    }
}

fn on_slimkvm_shutdown() {
    APP_QUITTING.store(true, Ordering::Release);
    if let Some(app) = TAURI_APP.get() {
        app.exit(0);
    }
}

fn main() {
    // Enable Per-Monitor V2 DPI awareness before spawning the Win32 core thread or creating any
    // windows/hooks so virtual desktop bounds match `WH_MOUSE_LL` physical coordinates 1:1.
    slimkvm::sys::win::enable_per_monitor_dpi_awareness();

    // Enforce single instance across standalone & Tauri builds
    let (_single_guard, already_exists) = NamedMutex::create("Local\\SlimKVM");
    if already_exists {
        notify_existing_instance();
        return;
    }

    // Wire SlimKVM tray / second-instance open & shutdown callbacks into Tauri v2
    slimkvm::ui::webui::set_external_open_handler(on_slimkvm_open_panel);
    slimkvm::app::set_shutdown_callback(on_slimkvm_shutdown);

    // Run SlimKVM's native Win32 core (hooks, clipboard COM, DXGI/H.264, P2P mesh, tray) on its own STA thread
    std::thread::spawn(|| {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_TAB_CLASSES | ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES,
        };
        unsafe {
            InitCommonControlsEx(&icc);
        }
        wsa_init();
        let ole_ok = unsafe { OleInitialize(ptr::null()) } >= 0;

        slimkvm::app::run();

        if ole_ok {
            unsafe {
                let _ = OleSetClipboard(ptr::null_mut());
                OleUninitialize();
            }
        }
    });

    // Wait briefly for loopback WebUI server to bind before initial React render
    for _ in 0..40 {
        if slimkvm::ui::webui::get_active_server_info().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_backend_info,
            get_app_version,
            check_for_update,
            perform_update,
            open_external_url
        ])
        .setup(|app| {
            let _ = TAURI_APP.set(app.handle().clone());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Failed to build SlimKVM Tauri v2 application");

    app.run(|app_handle, event| match event {
        // Low-memory lifecycle: destroy WebView2 window on Close so browser RAM drops to 0 MB while SlimKVM stays in tray
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } => {
            if label == "main" && !APP_QUITTING.load(Ordering::Acquire) {
                api.prevent_close();
                if let Some(win) = app_handle.get_webview_window("main") {
                    let _ = win.destroy();
                }
            }
        }
        RunEvent::ExitRequested { api, .. } => {
            if !APP_QUITTING.load(Ordering::Acquire) {
                api.prevent_exit();
            }
        }
        _ => {}
    });
}
