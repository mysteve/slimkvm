use serde::{Deserialize, Serialize};
use slimkvm::net::crypto::Sha256;
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const INTERNET_SCHEME_HTTPS: i32 = 2;

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/mysteve/slimkvm/releases/latest";
const LATEST_RELEASE_WEB: &str = "https://github.com/mysteve/slimkvm/releases/latest";
const RELEASES_ATOM_URL: &str = "https://github.com/mysteve/slimkvm/releases.atom";
const RELEASE_DOWNLOAD_BASE: &str = "https://github.com/mysteve/slimkvm/releases/download";
const RELEASES_URL: &str = "https://github.com/mysteve/slimkvm/releases";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub has_update: bool,
    pub install_mode: String, // "installer" | "portable"
    pub release_url: String,
    pub published_at: String,
    pub notes: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub checksums_url: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateProgress {
    pub stage: String, // "downloading" | "verifying" | "installing"
    pub downloaded: u64,
    pub total: u64,
    pub percent: u8,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: Option<String>,
    published_at: Option<String>,
    body: Option<String>,
    assets: Option<Vec<GhAsset>>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Deserialize)]
struct GhWebLatest {
    tag_name: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn detect_install_mode() -> &'static str {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("uninstall.exe").exists() {
                return "installer";
            }
        }
    }
    "portable"
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, pre))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let Some((lmaj, lmin, lpat, lpre)) = parse_semver(latest) else {
        return false;
    };
    let Some((cmaj, cmin, cpat, cpre)) = parse_semver(current) else {
        return false;
    };
    if (lmaj, lmin, lpat) != (cmaj, cmin, cpat) {
        return (lmaj, lmin, lpat) > (cmaj, cmin, cpat);
    }
    // Stable release is newer than pre-release of the same version
    match (lpre, cpre) {
        (None, Some(_)) => true,
        (Some(lp), Some(cp)) => lp > cp,
        _ => false,
    }
}

fn is_allowed_github_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("").to_ascii_lowercase();
    host == "api.github.com"
        || host == "github.com"
        || host == "objects.githubusercontent.com"
        || host == "release-assets.githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
}

struct WinHttpHandle(*mut core::ffi::c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn crack_https_url(url: &str) -> Result<(String, u16, String), String> {
    if !is_allowed_github_url(url) {
        return Err(format!("Blocked non-GitHub URL: {url}"));
    }
    let wurl = to_wide(url);
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 1024];

    let mut comps: URL_COMPONENTS = unsafe { core::mem::zeroed() };
    comps.dwStructSize = core::mem::size_of::<URL_COMPONENTS>() as u32;
    comps.lpszHostName = host_buf.as_mut_ptr();
    comps.dwHostNameLength = host_buf.len() as u32;
    comps.lpszUrlPath = path_buf.as_mut_ptr();
    comps.dwUrlPathLength = path_buf.len() as u32;
    comps.lpszExtraInfo = extra_buf.as_mut_ptr();
    comps.dwExtraInfoLength = extra_buf.len() as u32;

    let ok = unsafe { WinHttpCrackUrl(wurl.as_ptr(), (wurl.len() - 1) as u32, 0, &mut comps) };
    if ok == 0 {
        return Err(format!("WinHttpCrackUrl failed (err={})", unsafe {
            GetLastError()
        }));
    }
    if comps.nScheme != INTERNET_SCHEME_HTTPS {
        return Err("Only HTTPS URLs are permitted".into());
    }
    let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
    let mut full_path = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
    if comps.dwExtraInfoLength > 0 {
        full_path.push_str(&String::from_utf16_lossy(
            &extra_buf[..comps.dwExtraInfoLength as usize],
        ));
    }
    if full_path.is_empty() {
        full_path.push('/');
    }
    Ok((host, comps.nPort, full_path))
}

fn winhttp_stream<F>(url: &str, accept: Option<&str>, mut on_chunk: F) -> Result<u64, String>
where
    F: FnMut(&[u8], u64, u64) -> Result<(), String>,
{
    let (host, port, path) = crack_https_url(url)?;
    let ua = to_wide(&format!("SlimKVM/{}", current_version()));

    let h_session = WinHttpHandle(unsafe {
        WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    if h_session.0.is_null() {
        return Err(format!("WinHttpOpen failed (err={})", unsafe {
            GetLastError()
        }));
    }

    unsafe {
        WinHttpSetTimeouts(h_session.0, 10_000, 15_000, 15_000, 45_000);
    }

    let whost = to_wide(&host);
    let h_conn = WinHttpHandle(unsafe { WinHttpConnect(h_session.0, whost.as_ptr(), port, 0) });
    if h_conn.0.is_null() {
        return Err(format!("WinHttpConnect failed (err={})", unsafe {
            GetLastError()
        }));
    }

    let wverb = to_wide("GET");
    let wpath = to_wide(&path);
    let h_req = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            h_conn.0,
            wverb.as_ptr(),
            wpath.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if h_req.0.is_null() {
        return Err(format!("WinHttpOpenRequest failed (err={})", unsafe {
            GetLastError()
        }));
    }

    // Disallow HTTPS -> HTTP downgrade on redirects
    let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
    unsafe {
        WinHttpSetOption(
            h_req.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        );
    }

    if let Some(acc) = accept {
        let hdr = to_wide(&format!("Accept: {acc}\r\n"));
        unsafe {
            WinHttpAddRequestHeaders(
                h_req.0,
                hdr.as_ptr(),
                (hdr.len() - 1) as u32,
                WINHTTP_ADDREQ_FLAG_ADD,
            );
        }
    }

    let sent = unsafe {
        WinHttpSendRequest(
            h_req.0,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            0,
            0,
        )
    };
    if sent == 0 {
        return Err(format!("Network request failed (WinHTTP err={})", unsafe {
            GetLastError()
        }));
    }

    if unsafe { WinHttpReceiveResponse(h_req.0, ptr::null_mut()) } == 0 {
        return Err(format!("No response from GitHub (WinHTTP err={})", unsafe {
            GetLastError()
        }));
    }

    let mut status_code: u32 = 0;
    let mut status_len = core::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            h_req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status_code as *mut u32 as *mut core::ffi::c_void,
            &mut status_len,
            ptr::null_mut(),
        );
    }
    if status_code < 200 || status_code >= 300 {
        return Err(format!("GitHub HTTP {status_code}"));
    }

    // Query Content-Length if available
    let mut cl_buf = [0u16; 32];
    let mut cl_bytes = (cl_buf.len() * 2) as u32;
    let total: u64 = if unsafe {
        WinHttpQueryHeaders(
            h_req.0,
            WINHTTP_QUERY_CONTENT_LENGTH,
            ptr::null(),
            cl_buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut cl_bytes,
            ptr::null_mut(),
        )
    } != 0
    {
        let chars = (cl_bytes as usize) / 2;
        String::from_utf16_lossy(&cl_buf[..chars])
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
    } else {
        0
    };

    let mut downloaded: u64 = 0;
    let mut buf = vec![0u8; 65_536];
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(h_req.0, &mut avail) } == 0 {
            return Err(format!("WinHttpQueryDataAvailable failed (err={})", unsafe {
                GetLastError()
            }));
        }
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(buf.len()) as u32;
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                h_req.0,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                to_read,
                &mut read,
            )
        } == 0
        {
            return Err(format!("WinHttpReadData failed (err={})", unsafe {
                GetLastError()
            }));
        }
        if read == 0 {
            break;
        }
        downloaded += read as u64;
        on_chunk(&buf[..read as usize], downloaded, total)?;
    }

    Ok(downloaded)
}

fn http_get_text(url: &str, accept: Option<&str>) -> Result<String, String> {
    let mut data = Vec::new();
    winhttp_stream(url, accept, |chunk, downloaded, _| {
        if downloaded > 4 * 1024 * 1024 {
            return Err("Metadata response too large".into());
        }
        data.extend_from_slice(chunk);
        Ok(())
    })?;
    String::from_utf8(data).map_err(|e| format!("Invalid UTF-8 response: {e}"))
}

fn parse_expected_sha256(sums_text: &str, asset_name: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name.eq_ignore_ascii_case(asset_name)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn parse_sha256sums_assets(sums_text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(raw_name) = parts.next() else { continue };
        let name = raw_name.trim_start_matches('*');
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !name.is_empty() {
            names.push(name.to_string());
        }
    }
    names
}

fn unescape_html(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn html_to_plain_notes(escaped_html: &str) -> String {
    let html = unescape_html(escaped_html)
        .replace("</li>", "\n")
        .replace("<li>", "- ")
        .replace("</p>", "\n")
        .replace("</h2>", "\n")
        .replace("</h3>", "\n")
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n");
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let mut lines = Vec::new();
    for line in out.lines() {
        let t = line.trim();
        if !t.is_empty() {
            // Stop before the repetitive download selection table in release notes
            if t.starts_with("下载选择建议") || t.starts_with("Download Options") {
                break;
            }
            lines.push(t.to_string());
        }
    }
    lines.join("\n")
}

fn extract_xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let start_pos = xml.find(&open)?;
    let after_open = &xml[start_pos + open.len()..];
    let gt = after_open.find('>')?;
    let body = &after_open[gt + 1..];
    let close = format!("</{tag}>");
    let end_pos = body.find(&close)?;
    Some(&body[..end_pos])
}

fn parse_atom_release_entry(atom_xml: &str, tag_name: &str) -> Option<(String, String)> {
    let marker = format!("/releases/tag/{tag_name}\"");
    let mut rest = atom_xml;
    while let Some(es) = rest.find("<entry>") {
        let sub = &rest[es..];
        let Some(ee) = sub.find("</entry>") else { break };
        let entry = &sub[..ee + 8];
        if entry.contains(&marker) {
            let updated = extract_xml_tag(entry, "updated")
                .unwrap_or("")
                .trim()
                .to_string();
            let notes = extract_xml_tag(entry, "content")
                .map(html_to_plain_notes)
                .unwrap_or_default();
            return Some((updated, notes));
        }
        rest = &sub[ee + 8..];
    }
    None
}

fn check_via_github_api(cur: &str, mode: &str) -> Result<UpdateInfo, String> {
    let body = http_get_text(LATEST_RELEASE_API, Some("application/vnd.github+json"))?;
    let rel: GhRelease = serde_json::from_str(&body)
        .map_err(|e| format!("Failed to parse GitHub release JSON: {e}"))?;

    let latest_ver = rel.tag_name.trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(&rel.tag_name, cur);
    let assets = rel.assets.unwrap_or_default();

    let pick_asset = |suffix: &str| {
        assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(suffix))
    };

    let chosen = if mode == "installer" {
        pick_asset("-win64-setup.exe")
            .or_else(|| pick_asset("-setup.exe"))
            .or_else(|| pick_asset("-win64-portable.exe"))
    } else {
        pick_asset("-win64-portable.exe")
            .or_else(|| pick_asset("-portable.exe"))
            .or_else(|| pick_asset("-win64-setup.exe"))
    };

    let checksums = assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"));

    let (asset_name, asset_url, asset_size) = match chosen {
        Some(a) => (a.name.clone(), a.browser_download_url.clone(), a.size),
        None => (String::new(), String::new(), 0),
    };

    Ok(UpdateInfo {
        current_version: cur.to_string(),
        latest_version: latest_ver,
        tag_name: rel.tag_name,
        has_update,
        install_mode: mode.to_string(),
        release_url: rel.html_url.unwrap_or_else(|| RELEASES_URL.to_string()),
        published_at: rel.published_at.unwrap_or_default(),
        notes: rel.body.unwrap_or_default(),
        asset_name,
        asset_url,
        asset_size,
        checksums_url: checksums
            .map(|c| c.browser_download_url.clone())
            .unwrap_or_default(),
    })
}

/// Fallback when `api.github.com` returns 403/429 (e.g. shared proxy exit IP exhausted the
/// 60 req/hr anonymous REST API quota). Uses `github.com/releases/latest` (`Accept: application/json`)
/// + `SHA256SUMS.txt` + `releases.atom`, which do not consume the REST API rate limit.
fn check_via_github_web(cur: &str, mode: &str) -> Result<UpdateInfo, String> {
    let body = http_get_text(LATEST_RELEASE_WEB, Some("application/json"))?;
    let web: GhWebLatest = serde_json::from_str(&body)
        .map_err(|e| format!("Failed to parse GitHub latest release info: {e}"))?;

    let tag_name = web.tag_name.trim().to_string();
    if tag_name.is_empty() || !tag_name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        return Err("Invalid release tag returned by GitHub".into());
    }

    let latest_ver = tag_name.trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(&tag_name, cur);
    let release_url = format!("{RELEASES_URL}/tag/{tag_name}");
    let checksums_url = format!("{RELEASE_DOWNLOAD_BASE}/{tag_name}/SHA256SUMS.txt");

    let mut asset_names = http_get_text(&checksums_url, None)
        .map(|txt| parse_sha256sums_assets(&txt))
        .unwrap_or_default();
    if asset_names.is_empty() {
        asset_names.push(format!("SlimKVM-{tag_name}-win64-setup.exe"));
        asset_names.push(format!("SlimKVM-{tag_name}-win64-portable.exe"));
    }

    let pick_name = |suffix: &str| {
        asset_names
            .iter()
            .find(|n| n.to_ascii_lowercase().ends_with(suffix))
            .cloned()
    };
    let asset_name = if mode == "installer" {
        pick_name("-win64-setup.exe")
            .or_else(|| pick_name("-setup.exe"))
            .or_else(|| pick_name("-win64-portable.exe"))
            .unwrap_or_default()
    } else {
        pick_name("-win64-portable.exe")
            .or_else(|| pick_name("-portable.exe"))
            .or_else(|| pick_name("-win64-setup.exe"))
            .unwrap_or_default()
    };
    let asset_url = if asset_name.is_empty() {
        String::new()
    } else {
        format!("{RELEASE_DOWNLOAD_BASE}/{tag_name}/{asset_name}")
    };

    let (published_at, notes) = http_get_text(RELEASES_ATOM_URL, Some("application/atom+xml"))
        .ok()
        .and_then(|xml| parse_atom_release_entry(&xml, &tag_name))
        .unwrap_or_default();

    Ok(UpdateInfo {
        current_version: cur.to_string(),
        latest_version: latest_ver,
        tag_name,
        has_update,
        install_mode: mode.to_string(),
        release_url,
        published_at,
        notes,
        asset_name,
        asset_url,
        asset_size: 0,
        checksums_url,
    })
}

pub fn check_latest_sync() -> Result<UpdateInfo, String> {
    let cur = current_version();
    let mode = detect_install_mode();
    match check_via_github_api(cur, mode) {
        Ok(info) => Ok(info),
        Err(api_err) => check_via_github_web(cur, mode).map_err(|web_err| {
            if api_err.contains("403") || api_err.contains("429") {
                format!("GitHub API 限流且备用检查失败（{web_err}）")
            } else {
                api_err
            }
        }),
    }
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect()
}

fn emit_progress(app: &AppHandle, stage: &str, downloaded: u64, total: u64) {
    let percent = if total > 0 {
        ((downloaded.saturating_mul(100)) / total).min(100) as u8
    } else if stage == "verifying" || stage == "installing" {
        100
    } else {
        0
    };
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: stage.to_string(),
            downloaded,
            total,
            percent,
        },
    );
}

fn download_and_verify(app: &AppHandle, info: &UpdateInfo) -> Result<PathBuf, String> {
    if info.asset_url.is_empty() || info.asset_name.is_empty() {
        return Err("No compatible Windows executable asset found in this release".into());
    }
    if !is_allowed_github_url(&info.asset_url) {
        return Err("Refused download from non-GitHub URL".into());
    }

    // Fetch SHA256SUMS.txt first when present
    let expected_hash = if !info.checksums_url.is_empty() {
        let sums = http_get_text(&info.checksums_url, None)?;
        parse_expected_sha256(&sums, &info.asset_name)
    } else {
        None
    };

    let tmp_dir = std::env::temp_dir().join("SlimKVM-Update");
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Failed to create temp dir: {e}"))?;

    let safe_name = sanitize_filename(&info.asset_name);
    if !safe_name.to_ascii_lowercase().ends_with(".exe") {
        return Err("Invalid update asset filename".into());
    }
    let dst_path = tmp_dir.join(&safe_name);
    let _ = fs::remove_file(&dst_path);

    let mut file =
        File::create(&dst_path).map_err(|e| format!("Failed to create update file: {e}"))?;
    let mut hasher = Sha256::new().ok_or_else(|| "Windows CNG SHA-256 unavailable".to_string())?;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let fallback_total = info.asset_size;

    emit_progress(app, "downloading", 0, fallback_total);

    let dl_res = winhttp_stream(&info.asset_url, None, |chunk, downloaded, resp_total| {
        file.write_all(chunk)
            .map_err(|e| format!("Failed to write update file: {e}"))?;
        hasher.update(chunk);
        let total = if resp_total > 0 {
            resp_total
        } else {
            fallback_total
        };
        if last_emit.elapsed() >= Duration::from_millis(80) || (total > 0 && downloaded >= total) {
            emit_progress(app, "downloading", downloaded, total);
            last_emit = Instant::now();
        }
        Ok(())
    });

    if let Err(e) = dl_res {
        drop(file);
        let _ = fs::remove_file(&dst_path);
        return Err(e);
    }

    file.flush()
        .map_err(|e| format!("Failed to flush update file: {e}"))?;
    drop(file);

    emit_progress(app, "verifying", info.asset_size, info.asset_size);

    let actual_hash = bytes_to_hex(&hasher.finalize());
    if let Some(exp) = expected_hash {
        if actual_hash != exp {
            let _ = fs::remove_file(&dst_path);
            return Err(format!(
                "SHA-256 checksum mismatch (expected {}, got {})",
                &exp[..12],
                &actual_hash[..12]
            ));
        }
    }

    Ok(dst_path)
}

fn spawn_portable_self_replace(downloaded_exe: &Path) -> Result<(), String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("Cannot resolve current exe path: {e}"))?;
    let pid = std::process::id();
    let script_path = downloaded_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("apply_update.ps1");

    // Uses environment variables for paths to avoid any quoting / injection edge cases
    let script = r#"
$ErrorActionPreference = 'Stop'
$pidToWait = [int]$env:SKVM_PID
$src = $env:SKVM_SRC
$dst = $env:SKVM_DST
$bak = "$dst.bak"

for ($i = 0; $i -lt 100; $i++) {
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 200
}
Start-Sleep -Milliseconds 300

$replaced = $false
for ($try = 0; $try -lt 15; $try++) {
    try {
        if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue }
        if (Test-Path -LiteralPath $dst) { Move-Item -LiteralPath $dst -Destination $bak -Force }
        Move-Item -LiteralPath $src -Destination $dst -Force
        if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue }
        $replaced = $true
        break
    } catch {
        if ((-not (Test-Path -LiteralPath $dst)) -and (Test-Path -LiteralPath $bak)) {
            Move-Item -LiteralPath $bak -Destination $dst -Force -ErrorAction SilentlyContinue
        }
        Start-Sleep -Milliseconds 400
    }
}

if ($replaced -and (Test-Path -LiteralPath $dst)) {
    Start-Process -FilePath $dst
}
"#;
    fs::write(&script_path, script)
        .map_err(|e| format!("Failed to write update helper script: {e}"))?;

    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .env("SKVM_PID", pid.to_string())
        .env("SKVM_SRC", downloaded_exe)
        .env("SKVM_DST", &current_exe)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to spawn portable updater: {e}"))?;

    Ok(())
}

pub fn run_update_sync(app: &AppHandle, info: UpdateInfo) -> Result<(), String> {
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("An update is already in progress".into());
    }

    let result = (|| {
        let downloaded = download_and_verify(app, &info)?;
        emit_progress(app, "installing", info.asset_size, info.asset_size);

        let is_setup = info.asset_name.to_ascii_lowercase().contains("-setup.exe");
        if is_setup {
            Command::new(&downloaded)
                .spawn()
                .map_err(|e| format!("Failed to launch installer: {e}"))?;
        } else {
            spawn_portable_self_replace(&downloaded)?;
        }
        Ok(())
    })();

    if result.is_err() {
        UPDATE_IN_PROGRESS.store(false, Ordering::Release);
    }
    result
}

pub fn open_github_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://github.com/mysteve/slimkvm") {
        return Err("Only SlimKVM GitHub URLs may be opened".into());
    }
    let wop = to_wide("open");
    let wurl = to_wide(url);
    let rc = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            wop.as_ptr(),
            wurl.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc as isize) <= 32 {
        return Err("Failed to open browser URL".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("v0.2.0", "0.1.0"));
        assert!(is_newer_version("v0.1.1", "0.1.0"));
        assert!(is_newer_version("v1.0.0", "0.9.9"));
        assert!(is_newer_version("v0.1.0", "0.1.0-beta.1"));
        assert!(!is_newer_version("v0.1.0", "0.1.0"));
        assert!(!is_newer_version("v0.0.9", "0.1.0"));
        assert!(!is_newer_version("v0.1.0-rc.1", "0.1.0"));
    }

    #[test]
    fn test_parse_sha256sums() {
        let sample = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  SlimKVM-v0.2.0-win64-portable.exe\n\
                      0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  SlimKVM-v0.2.0-win64-setup.exe\n";
        assert_eq!(
            parse_expected_sha256(sample, "SlimKVM-v0.2.0-win64-portable.exe").as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert!(parse_expected_sha256(sample, "missing.exe").is_none());
        let names = parse_sha256sums_assets(sample);
        assert_eq!(names.len(), 2);
        assert_eq!(names[0], "SlimKVM-v0.2.0-win64-portable.exe");
    }

    #[test]
    fn test_parse_atom_release_entry() {
        let atom = r#"<feed><entry><updated>2026-12-02T06:54:07Z</updated><link href="https://github.com/mysteve/slimkvm/releases/tag/v0.1.3"/><content type="html">&lt;h3&gt;本次发布摘要&lt;/h3&gt;&lt;p&gt;修复远程连接问题&lt;/p&gt;&lt;h3&gt;下载选择建议&lt;/h3&gt;&lt;p&gt;ignored&lt;/p&gt;</content></entry></feed>"#;
        let (ts, notes) = parse_atom_release_entry(atom, "v0.1.3").expect("entry parsed");
        assert_eq!(ts, "2026-12-02T06:54:07Z");
        assert!(notes.contains("修复远程连接问题"));
        assert!(!notes.contains("ignored"));
    }

    #[test]
    #[ignore]
    fn test_live_check_latest_via_system_proxy() {
        let info = check_latest_sync().expect("live check_latest_sync should succeed even if API is rate-limited");
        println!("LIVE CHECK OK: tag={} asset={} url={} notes_len={}", info.tag_name, info.asset_name, info.asset_url, info.notes.len());
        assert!(!info.tag_name.is_empty());
        assert!(info.asset_url.starts_with("https://github.com/mysteve/slimkvm/releases/download/"));
    }
}
