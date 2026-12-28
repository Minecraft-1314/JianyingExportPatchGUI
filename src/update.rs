//! GitHub Releases 更新检查、下载校验与单文件自更新。
//!
//! 更新源固定为本仓库的 Release：
//! `https://github.com/Minecraft-1314/JianyingExportPatchGUI/releases/latest/download/latest.json`
//! 清单和可执行文件都通过 HTTPS 获取，下载后按清单中的大小与 SHA-256 校验。
//! 更新流程只替换 `JianyingExportPatchGUI.exe` 自身；剪映的 VECreator.dll 不会被改动。

use std::ffi::c_void;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::thread;
use std::time::Duration;
use std::{mem::size_of, os::windows::ffi::OsStrExt};

use serde_json::Value;
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT, SYNCHRONIZE,
};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

use crate::error::{Error, Result};
use crate::i18n::{tr, Lang};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO: &str = "Minecraft-1314/JianyingExportPatchGUI";
pub const LATEST_URL: &str =
    "https://github.com/Minecraft-1314/JianyingExportPatchGUI/releases/latest/download/latest.json";
const RELEASE_PREFIX: &str =
    "https://github.com/Minecraft-1314/JianyingExportPatchGUI/releases/download/";
const MANIFEST_MAX: usize = 256 * 1024;
const UPDATE_MAX: u64 = 200 * 1024 * 1024;
const UPDATE_EXE_NAME: &str = "JianyingExportPatchGUI.exe";

#[derive(Debug, Clone)]
pub struct Manifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
}

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub manifest: Manifest,
    pub current: String,
    pub available: bool,
}

#[derive(Debug, Clone)]
pub enum UpdateOutcome {
    UpToDate { current: String },
    Ready { version: String, path: PathBuf },
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn update_error(lang: Lang, zh: &'static str, en: &'static str, detail: impl AsRef<str>) -> Error {
    Error::Update(format!("{}: {}", tr(lang, zh, en), detail.as_ref()))
}

fn last_error(lang: Lang, zh: &'static str, en: &'static str) -> Error {
    update_error(lang, zh, en, io::Error::last_os_error().to_string())
}

fn split_https_url(url: &str, lang: Lang) -> Result<(&str, &str)> {
    let rest = url.strip_prefix("https://").ok_or_else(|| {
        update_error(
            lang,
            "更新地址无效",
            "Invalid update URL",
            tr(lang, "仅允许 https://", "only https:// is allowed"),
        )
    })?;
    let slash = rest.find('/').ok_or_else(|| {
        update_error(
            lang,
            "更新地址无效",
            "Invalid update URL",
            tr(lang, "缺少路径", "missing path"),
        )
    })?;
    let host = &rest[..slash];
    let path = &rest[slash..];
    if host.is_empty()
        || host.contains('@')
        || host.contains(':')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(update_error(
            lang,
            "更新地址无效",
            "Invalid update URL",
            tr(lang, "主机名不合法", "invalid host"),
        ));
    }
    Ok((host, path))
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn new(handle: *mut c_void) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// 通过 WinHTTP 发起一次只读 GET。只接受 HTTPS，重定向不允许降级到 HTTP。
fn http_get(url: &str, max_bytes: usize, lang: Lang) -> Result<Vec<u8>> {
    let (host, path) = split_https_url(url, lang)?;
    let agent = wide(&format!("JianyingExportPatch/{}", CURRENT_VERSION));
    let host_w = wide(host);
    let path_w = wide(path);
    let verb_w = wide("GET");

    unsafe {
        let session = WinHttpHandle::new(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))
        .or_else(|| {
            WinHttpHandle::new(WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                null(),
                null(),
                0,
            ))
        })
        .ok_or_else(|| {
            last_error(
                lang,
                "无法初始化 WinHTTP",
                "Could not initialize WinHTTP",
            )
        })?;

        let _ = WinHttpSetTimeouts(session.0, 8_000, 12_000, 15_000, 60_000);

        let connect = WinHttpHandle::new(WinHttpConnect(session.0, host_w.as_ptr(), 443, 0))
            .ok_or_else(|| {
                last_error(
                    lang,
                    "无法连接更新服务器",
                    "Could not connect to the update server",
                )
            })?;

        let request = WinHttpHandle::new(WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))
        .ok_or_else(|| {
            last_error(
                lang,
                "无法创建更新请求",
                "Could not create the update request",
            )
        })?;

        // 拒绝 HTTPS -> HTTP 降级；HTTPS -> HTTPS 仍会自动跟随 GitHub 的下载重定向。
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        let _ = WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0 {
            return Err(last_error(
                lang,
                "发送更新请求失败",
                "Could not send the update request",
            ));
        }
        if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return Err(last_error(
                lang,
                "接收更新响应失败",
                "Could not receive the update response",
            ));
        }

        let mut status: u32 = 0;
        let mut status_len = size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            null_mut(),
        ) == 0
        {
            return Err(last_error(
                lang,
                "读取 HTTP 状态码失败",
                "Could not read the HTTP status code",
            ));
        }
        if status != 200 {
            return Err(update_error(
                lang,
                "更新服务器返回错误",
                "The update server returned an error",
                format!("HTTP {status}"),
            ));
        }

        let mut data = Vec::new();
        let mut buffer = [0u8; 16 * 1024];
        loop {
            let mut available: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                return Err(last_error(
                    lang,
                    "读取更新响应失败",
                    "Could not read the update response",
                ));
            }
            if available == 0 {
                break;
            }
            let want = available.min(buffer.len() as u32);
            let mut got: u32 = 0;
            if WinHttpReadData(
                request.0,
                buffer.as_mut_ptr() as *mut c_void,
                want,
                &mut got,
            ) == 0
            {
                return Err(last_error(
                    lang,
                    "读取更新响应失败",
                    "Could not read the update response",
                ));
            }
            if got == 0 {
                break;
            }
            if data.len().saturating_add(got as usize) > max_bytes {
                return Err(update_error(
                    lang,
                    "更新内容超过大小限制",
                    "The update payload exceeds the size limit",
                    format!("> {max_bytes} bytes"),
                ));
            }
            data.extend_from_slice(&buffer[..got as usize]);
        }
        Ok(data)
    }
}

fn version_key(version: &str) -> Option<[u32; 4]> {
    let trimmed = version.trim().trim_start_matches('v');
    let parts: Vec<&str> = trimmed.split('.').collect();
    if !(3..=4).contains(&parts.len()) {
        return None;
    }
    let mut key = [0u32; 4];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() || part.len() > 5 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        key[i] = part.parse::<u32>().ok()?;
    }
    Some(key)
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (version_key(latest), version_key(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn parse_manifest(body: &str, lang: Lang) -> Result<Manifest> {
    let value: Value = serde_json::from_str(body).map_err(|error| {
        update_error(
            lang,
            "更新清单解析失败",
            "Could not parse the update manifest",
            error.to_string(),
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        update_error(
            lang,
            "更新清单格式错误",
            "Invalid update manifest",
            tr(lang, "根节点必须是对象", "root must be an object"),
        )
    })?;

    let raw_version = object
        .get("version")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            update_error(
                lang,
                "更新清单缺少版本号",
                "Update manifest is missing version",
                "version",
            )
        })?;
    let version = raw_version.trim().trim_start_matches('v').to_string();
    if version_key(&version).is_none() {
        return Err(update_error(
            lang,
            "更新清单版本号无效",
            "Invalid version in update manifest",
            version,
        ));
    }

    let url = object
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            update_error(
                lang,
                "更新清单缺少下载地址",
                "Update manifest is missing download URL",
                "url",
            )
        })?
        .trim()
        .to_string();
    let expected_url = format!("{RELEASE_PREFIX}v{version}/{UPDATE_EXE_NAME}");
    if url != expected_url {
        return Err(update_error(
            lang,
            "更新清单下载地址不受信任",
            "Untrusted download URL in update manifest",
            format!("expected {expected_url}"),
        ));
    }

    let sha256 = object
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            update_error(
                lang,
                "更新清单缺少 SHA-256",
                "Update manifest is missing SHA-256",
                "sha256",
            )
        })?
        .trim()
        .to_ascii_lowercase();
    if !valid_sha256(&sha256) {
        return Err(update_error(
            lang,
            "更新清单 SHA-256 无效",
            "Invalid SHA-256 in update manifest",
            sha256,
        ));
    }

    let size = object.get("size").and_then(Value::as_u64).ok_or_else(|| {
        update_error(
            lang,
            "更新清单缺少大小",
            "Update manifest is missing size",
            "size",
        )
    })?;
    if size == 0 || size > UPDATE_MAX {
        return Err(update_error(
            lang,
            "更新清单大小超出范围",
            "Update manifest size is out of range",
            size.to_string(),
        ));
    }

    let notes = object
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(2000)
        .collect::<String>();

    Ok(Manifest {
        version,
        url,
        sha256,
        size,
        notes,
    })
}

pub fn check_for_update(lang: Lang) -> Result<UpdateInfo> {
    let body = http_get(LATEST_URL, MANIFEST_MAX, lang)?;
    let text = String::from_utf8(body).map_err(|error| {
        update_error(
            lang,
            "更新清单不是有效的 UTF-8",
            "Update manifest is not valid UTF-8",
            error.to_string(),
        )
    })?;
    let manifest = parse_manifest(&text, lang)?;
    let available = is_newer(&manifest.version, CURRENT_VERSION);
    Ok(UpdateInfo {
        manifest,
        current: CURRENT_VERSION.to_string(),
        available,
    })
}

fn update_cache_dirs(version: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.push(
        std::env::temp_dir()
            .join("JianyingExportPatch")
            .join("updates")
            .join(format!("v{version}")),
    );
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(
            PathBuf::from(local)
                .join("JianyingExportPatch")
                .join("updates")
                .join(format!("v{version}")),
        );
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(
                parent
                    .join(".update-cache")
                    .join(format!("v{version}")),
            );
        }
    }
    dirs
}

pub fn download_update(manifest: &Manifest, lang: Lang) -> Result<PathBuf> {
    let bytes = http_get(&manifest.url, manifest.size as usize, lang)?;
    if bytes.len() as u64 != manifest.size {
        return Err(update_error(
            lang,
            "更新文件大小不匹配",
            "Update file size mismatch",
            format!(
                "expected {} bytes, got {} bytes",
                manifest.size,
                bytes.len()
            ),
        ));
    }
    let actual = sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(&manifest.sha256) {
        return Err(update_error(
            lang,
            "更新文件 SHA-256 校验失败",
            "Update file failed SHA-256 verification",
            format!("expected {}, got {actual}", manifest.sha256),
        ));
    }

    let mut last_error_text = String::new();
    for dir in update_cache_dirs(&manifest.version) {
        if let Err(error) = fs::create_dir_all(&dir) {
            last_error_text = format!("{}: {error}", dir.display());
            continue;
        }
        let final_path = dir.join(UPDATE_EXE_NAME);
        let part_path = dir.join(format!("{UPDATE_EXE_NAME}.part"));
        let write_result = (|| -> io::Result<()> {
            fs::write(&part_path, &bytes)?;
            if let Ok(file) = fs::OpenOptions::new().write(true).open(&part_path) {
                let _ = file.sync_all();
            }
            if final_path.exists() {
                let _ = fs::remove_file(&final_path);
            }
            fs::rename(&part_path, &final_path)?;
            Ok(())
        })();
        match write_result {
            Ok(()) => return Ok(final_path),
            Err(error) => {
                let _ = fs::remove_file(&part_path);
                last_error_text = format!("{}: {error}", final_path.display());
            }
        }
    }
    Err(update_error(
        lang,
        "无法保存更新文件",
        "Could not save the update file",
        last_error_text,
    ))
}

/// 启动下载好的新版程序，让它在当前进程退出后替换旧 exe 并重新启动。
pub fn spawn_updater(new_exe: &Path, current_exe: &Path, lang: Lang) -> Result<()> {
    let pid = std::process::id();
    Command::new(new_exe)
        .arg("--apply-update")
        .arg(pid.to_string())
        .arg(current_exe)
        .arg("--lang")
        .arg(lang.code())
        .spawn()
        .map(|_| ())
        .map_err(|error| {
            update_error(
                lang,
                "无法启动更新程序",
                "Could not start the updater",
                error.to_string(),
            )
        })
}

fn wait_for_process_exit(pid: u32, timeout: Duration) {
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            thread::sleep(Duration::from_millis(1200));
            return;
        }
        let millis = timeout.as_millis().min(u32::MAX as u128) as u32;
        let _ = WaitForSingleObject(handle, millis);
        CloseHandle(handle);
    }
    thread::sleep(Duration::from_millis(350));
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    }
}

fn schedule_self_delete(path: &Path) {
    let path_w: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = MoveFileExW(path_w.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT);
    }
}

/// `--apply-update <旧进程 PID> <旧 exe 路径>` 的实现。
///
/// 只有当旧进程退出后才替换文件；替换失败会尽量还原旧文件。
pub fn run_apply_update(old_pid: u32, target: &Path, lang: Lang) -> std::result::Result<(), String> {
    let current = std::env::current_exe()
        .map_err(|error| format!("{}: {error}", tr(lang, "无法读取当前程序路径", "Could not read the current executable path")))?;
    let target = fs::canonicalize(target).map_err(|error| {
        format!(
            "{}: {error}",
            tr(lang, "找不到要替换的程序", "Could not find the executable to replace")
        )
    })?;
    if target.file_name().and_then(|name| name.to_str()) != Some(UPDATE_EXE_NAME) {
        return Err(tr(
            lang,
            "更新目标文件名不正确，已取消替换",
            "Unexpected update target filename; replacement cancelled",
        )
        .to_string());
    }
    if !target.is_file() {
        return Err(tr(
            lang,
            "更新目标不是可执行文件，已取消替换",
            "Update target is not an executable; replacement cancelled",
        )
        .to_string());
    }
    if same_file(&current, &target) {
        return Err(tr(
            lang,
            "更新程序与目标文件相同，已取消替换",
            "Updater and target are the same file; replacement cancelled",
        )
        .to_string());
    }

    wait_for_process_exit(old_pid, Duration::from_secs(40));

    let backup = target.with_file_name(format!("{UPDATE_EXE_NAME}.old"));
    let temp_new = target.with_file_name(format!("{UPDATE_EXE_NAME}.new"));
    let mut renamed = false;
    let mut last_error = String::new();
    for attempt in 0..24 {
        match fs::rename(&target, &backup) {
            Ok(()) => {
                renamed = true;
                break;
            }
            Err(error) => {
                last_error = error.to_string();
                if attempt < 23 {
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
    if !renamed {
        return Err(format!(
            "{}: {last_error}",
            tr(
                lang,
                "无法替换正在使用的程序文件",
                "Could not replace the executable file in use"
            )
        ));
    }

    let copy_result = fs::copy(&current, &temp_new).and_then(|_| fs::rename(&temp_new, &target));
    if let Err(error) = copy_result {
        let _ = fs::remove_file(&temp_new);
        let _ = fs::rename(&backup, &target);
        return Err(format!(
            "{}: {error}",
            tr(lang, "复制新版本失败", "Could not install the new version")
        ));
    }

    let spawn_result = Command::new(&target)
        .arg("--lang")
        .arg(lang.code())
        .spawn();
    if let Err(error) = spawn_result {
        let _ = fs::remove_file(&target);
        let _ = fs::rename(&backup, &target);
        return Err(format!(
            "{}: {error}",
            tr(lang, "新版本已替换，但重新启动失败", "The new version was installed but could not be restarted")
        ));
    }

    let _ = fs::remove_file(&backup);
    schedule_self_delete(&current);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_json(version: &str, sha: &str, size: u64) -> String {
        format!(
            r#"{{"version":"{version}","url":"{RELEASE_PREFIX}v{version}/{UPDATE_EXE_NAME}","sha256":"{sha}","size":{size},"notes":"test"}}"#
        )
    }

    #[test]
    fn version_comparison_is_numeric() {
        assert!(is_newer("1.10.0", "1.9.0"));
        assert!(is_newer("2.0.0", "1.99.99"));
        assert!(!is_newer("1.8.0", "1.8.0"));
        assert!(!is_newer("1.7.9", "1.8.0"));
        assert!(!is_newer("bogus", "1.8.0"));
    }

    #[test]
    fn manifest_requires_exact_repo_url_and_hash() {
        let sha = "a".repeat(64);
        let text = manifest_json("1.8.1", &sha, 123);
        let manifest = parse_manifest(&text, Lang::En).expect("valid manifest");
        assert_eq!(manifest.version, "1.8.1");
        assert_eq!(manifest.size, 123);

        let bad_url = text.replace(
            "github.com/Minecraft-1314/JianyingExportPatchGUI",
            "github.com/attacker/repo",
        );
        assert!(parse_manifest(&bad_url, Lang::En).is_err());

        let bad_hash = text.replace(&sha, "xyz");
        assert!(parse_manifest(&bad_hash, Lang::En).is_err());

        assert!(parse_manifest("{\"version\":\"1.8.1\"}", Lang::En).is_err());
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
