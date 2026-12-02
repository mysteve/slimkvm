use core::sync::atomic::{AtomicU8, Ordering};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

use crate::config::Language;

static CURRENT_LANG: AtomicU8 = AtomicU8::new(Language::Auto as u8);

pub fn set_language(lang: Language) {
    CURRENT_LANG.store(lang as u8, Ordering::Release);
}

pub fn get_language() -> Language {
    Language::from_u8(CURRENT_LANG.load(Ordering::Acquire))
}

/// Returns `true` if effective UI language is Simplified/Traditional Chinese.
pub fn is_zh() -> bool {
    match get_language() {
        Language::ZhCn => true,
        Language::EnUs => false,
        Language::Auto => {
            let lang_id = unsafe { GetUserDefaultUILanguage() };
            // Primary language ID 0x04 = LANG_CHINESE
            (lang_id & 0x03FF) == 0x04
        }
    }
}

pub fn effective_lang_code() -> &'static str {
    if is_zh() { "zh" } else { "en" }
}

/// Pick localized string dynamically according to active runtime language (Auto / ZH / EN).
#[inline]
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if is_zh() { zh } else { en }
}

// ---------- Centralized Bilingual Native UI Strings ----------

pub fn app_title() -> &'static str {
    "SlimKVM"
}
pub fn tray_disconnected() -> &'static str {
    tr("SlimKVM - 未连接", "SlimKVM - Disconnected")
}
pub fn tray_local() -> &'static str {
    tr("SlimKVM - 已连接（本机）", "SlimKVM - Connected (Local)")
}
pub fn tray_remote() -> &'static str {
    tr("SlimKVM - 正在控制远端", "SlimKVM - Controlling Remote")
}
pub fn tray_error() -> &'static str {
    tr("SlimKVM - 出错", "SlimKVM - Error")
}
pub fn menu_settings() -> &'static str {
    tr("打开控制面板…", "Open Control Panel...")
}
pub fn menu_pause() -> &'static str {
    tr("暂停共享", "Pause Sharing")
}
pub fn menu_lock_local() -> &'static str {
    tr("锁定在本机", "Lock to Local PC")
}
pub fn menu_dl_copy() -> &'static str {
    tr("下载到本机后再复制 (Ctrl+Alt+V)", "Download && Copy Files (Ctrl+Alt+V)")
}
pub fn menu_dl_folder() -> &'static str {
    tr("下载到文件夹…", "Download to Folder...")
}
pub fn menu_lang_toggle() -> &'static str {
    tr("切换语言: English", "Switch Language: 简体中文")
}
pub fn menu_reconnect() -> &'static str {
    tr("立即重连", "Reconnect Now")
}
pub fn menu_open_log() -> &'static str {
    tr("打开日志", "Open Log")
}
pub fn menu_exit() -> &'static str {
    tr("退出", "Exit")
}
pub fn msg_unpaired_try() -> &'static str {
    tr("有未配对的设备尝试连接，已拒绝。", "Rejected connection from an unpaired device.")
}
pub fn msg_src_offline() -> &'static str {
    tr("源机器不可达或已离线。", "Source machine is unreachable.")
}
pub fn msg_long_paths() -> &'static str {
    tr(
        "部分文件路径超过 260 字符，请使用『下载到文件夹…』取回。",
        "Some paths exceed MAX_PATH; use 'Download to Folder...' to retrieve them.",
    )
}
pub fn msg_confirm_large() -> &'static str {
    tr(
        "文件总大小超过阈值（2 GB），是否继续下载？",
        "Total file size exceeds 2 GB. Continue downloading?",
    )
}
pub fn msg_dl_done() -> &'static str {
    tr("文件已下载并写入剪贴板，可直接 Ctrl+V 粘贴。", "Files downloaded and copied to clipboard.")
}
pub fn msg_no_files() -> &'static str {
    tr("当前剪贴板中没有可下载的远端文件。", "No remote files are currently available.")
}
pub fn msg_no_mouse() -> &'static str {
    tr(
        "未检测到物理鼠标，若看不到光标请在设置中开启「绘制软件光标」。",
        "No physical mouse detected. Enable Software Cursor in Options if cursor is invisible.",
    )
}
pub fn pair_title() -> &'static str {
    tr("SlimKVM 安全配对", "SlimKVM Device Pairing")
}
pub fn pair_desc_prefix() -> &'static str {
    tr("请核对两台电脑显示的 6 位安全码是否一致：", "Verify the 6-digit code matches on both PCs:")
}
pub fn pair_btn_confirm() -> &'static str {
    tr("一致（确认配对）", "Match (Confirm)")
}
pub fn pair_btn_reject() -> &'static str {
    tr("不一致（拒绝）", "Mismatch (Reject)")
}
pub fn pair_remaining_suffix() -> &'static str {
    tr(" 秒后超时", "s remaining")
}
pub fn prog_title() -> &'static str {
    tr("SlimKVM 文件传输", "SlimKVM File Transfer")
}
pub fn prog_preparing() -> &'static str {
    tr("正在准备传输…", "Preparing transfer...")
}
pub fn prog_cancel() -> &'static str {
    tr("取消", "Cancel")
}
pub fn msg_file_received_prefix() -> &'static str {
    tr("已收到来自远端的文件：", "Received remote file: ")
}
