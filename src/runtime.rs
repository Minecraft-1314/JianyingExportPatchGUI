//! Process discovery, verified in-memory patching and the one-byte vipBlock clear.
//! Nothing in this module modifies files on disk.

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::SystemTime;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::System::Diagnostics::Debug::{
    FlushInstructionCache, ReadProcessMemory, WriteProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{
    VirtualProtectEx, VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE,
    PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY,
};
use windows_sys::Win32::System::ProcessStatus::{
    EnumProcessModulesEx, GetModuleBaseNameW, GetModuleFileNameExW, LIST_MODULES_ALL,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};

use crate::error::{Error, Result};
use crate::i18n::{tr, Lang};
use crate::pe::PeImage;
use crate::vipr::{analyze_layout, fixed_layout, RuntimeLayout};

const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const PROCESS_VM_OPERATION: u32 = 0x0008;
const PROCESS_VM_READ: u32 = 0x0010;
const PROCESS_VM_WRITE: u32 = 0x0020;
const CHUNK: usize = 8 * 1024 * 1024;
const MAX_SCAN_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_REPORT_HITS: usize = 64;
const FLAG_OFFSET: usize = 0x18;

#[derive(Debug, Clone)]
pub struct Hit {
    pub pid: u32,
    pub object: u64,
    pub before: u8,
    pub after: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct SiteResult {
    pub pid: u32,
    pub va: u64,
    pub description: String,
    pub before: Vec<u8>,
    pub after: Option<Vec<u8>>,
    pub already: bool,
}

#[derive(Debug, Clone)]
pub struct LayoutInfo {
    pub pid: u32,
    pub path: String,
    pub label: String,
    pub source: &'static str,
    pub vtable_rva: u64,
    pub site_count: usize,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeReport {
    pub pids: Vec<u32>,
    pub sites: Vec<SiteResult>,
    pub hits: Vec<Hit>,
    pub errors: Vec<String>,
    pub layouts: Vec<LayoutInfo>,
    pub scanned_bytes: u64,
    pub dry_run: bool,
    pub lang: Lang,
}

impl Default for Lang {
    fn default() -> Self {
        Lang::Zh
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProcessStatus {
    pub pid: u32,
    pub path: String,
    pub layout_label: String,
    pub source: &'static str,
    pub pending: usize,
    pub applied: usize,
    pub unknown: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StatusReport {
    pub processes: Vec<ProcessStatus>,
    pub errors: Vec<String>,
    pub lang: Lang,
}

unsafe extern "system" fn collect_window_process(hwnd: HWND, lparam: LPARAM) -> i32 {
    let len = GetWindowTextLengthW(hwnd);
    if len > 0 {
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        if n > 0 {
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            let lower = title.to_ascii_lowercase();
            if title.contains("剪映") || lower.contains("jianyingpro") {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid != 0 {
                    let out = &mut *(lparam as *mut Vec<u32>);
                    out.push(pid);
                }
            }
        }
    }
    1
}

/// 某些受限会话里 Toolhelp 快照只返回同一隔离域内的进程，但顶层窗口仍然可见。
/// 以剪映窗口标题补充 PID，后续仍必须通过 VECreator.dll 模块校验，标题本身不作为可信依据。
fn window_process_ids() -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    unsafe {
        EnumWindows(Some(collect_window_process), &mut out as *mut _ as LPARAM);
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub fn app_process_ids() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
        while ok {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if name.eq_ignore_ascii_case("JianyingPro.exe") && !out.contains(&entry.th32ProcessID) {
                out.push(entry.th32ProcessID);
            }
            ok = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    for pid in window_process_ids() {
        if !out.contains(&pid) {
            out.push(pid);
        }
    }
    out
}

fn process_image_path(process: HANDLE) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
    };
    if ok == 0 || len == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

pub(crate) fn module_info(process: HANDLE) -> Option<(u64, PathBuf)> {
    unsafe {
        let mut modules = vec![null_mut::<c_void>(); 4096];
        let mut needed = 0u32;
        let mut bytes = (modules.len() * std::mem::size_of::<*mut c_void>()) as u32;
        let mut ok = EnumProcessModulesEx(
            process,
            modules.as_mut_ptr(),
            bytes,
            &mut needed,
            LIST_MODULES_ALL,
        );
        if ok == 0 {
            return None;
        }
        if needed > bytes {
            let count = (needed as usize / std::mem::size_of::<*mut c_void>()) + 64;
            if count <= 65536 {
                modules.resize(count, null_mut());
                bytes = (modules.len() * std::mem::size_of::<*mut c_void>()) as u32;
                ok = EnumProcessModulesEx(
                    process,
                    modules.as_mut_ptr(),
                    bytes,
                    &mut needed,
                    LIST_MODULES_ALL,
                );
                if ok == 0 {
                    return None;
                }
            }
        }
        let count = (needed as usize / std::mem::size_of::<*mut c_void>()).min(modules.len());
        let mut name = [0u16; 260];
        for &module in &modules[..count] {
            let len = GetModuleBaseNameW(process, module, name.as_mut_ptr(), name.len() as u32);
            if len == 0 {
                continue;
            }
            let module_name = String::from_utf16_lossy(&name[..len as usize]);
            if module_name.eq_ignore_ascii_case("VECreator.dll") {
                let mut file = [0u16; 1024];
                let n = GetModuleFileNameExW(process, module, file.as_mut_ptr(), file.len() as u32);
                let path = if n > 0 {
                    PathBuf::from(String::from_utf16_lossy(&file[..n as usize]))
                } else {
                    process_image_path(process)
                        .and_then(|p| p.parent().map(|d| d.join("VECreator.dll")))
                        .unwrap_or_default()
                };
                return Some((module as usize as u64, path));
            }
        }
    }
    None
}

pub(crate) fn read_exact(process: HANDLE, address: u64, size: usize) -> Option<Vec<u8>> {
    if size == 0 {
        return Some(Vec::new());
    }
    let mut buf = vec![0u8; size];
    let mut got = 0usize;
    let ok = unsafe {
        ReadProcessMemory(
            process,
            address as *const c_void,
            buf.as_mut_ptr() as *mut c_void,
            size,
            &mut got,
        )
    };
    if ok == 0 || got != size {
        return None;
    }
    Some(buf)
}

pub(crate) fn write_all(process: HANDLE, address: u64, data: &[u8]) -> bool {
    let mut wrote = 0usize;
    let ok = unsafe {
        WriteProcessMemory(
            process,
            address as *const c_void,
            data.as_ptr() as *const c_void,
            data.len(),
            &mut wrote,
        )
    };
    ok != 0 && wrote == data.len()
}

fn readable(protect: u32) -> bool {
    if protect & 0x100 != 0 {
        return false; // PAGE_GUARD
    }
    (protect
        & (PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY))
        != 0
}

fn classify(expected: &[u8], replacement: &[u8], actual: &[u8]) -> Option<bool> {
    if actual == expected {
        Some(false)
    } else if actual == replacement {
        Some(true)
    } else {
        None
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02X}");
    }
    s
}

unsafe fn write_code(process: HANDLE, address: u64, data: &[u8]) -> std::result::Result<(), String> {
    let mut old_protect = 0u32;
    let addr = address as *const c_void;
    if VirtualProtectEx(process, addr, data.len(), PAGE_EXECUTE_READWRITE, &mut old_protect) == 0 {
        return Err(format!(
            "VirtualProtectEx(RWX): {}",
            std::io::Error::last_os_error()
        ));
    }
    let wrote = write_all(process, address, data);
    let mut ignored = 0u32;
    let restored = VirtualProtectEx(process, addr, data.len(), old_protect, &mut ignored) != 0;
    if !wrote {
        return Err(tr(Lang::Zh, "WriteProcessMemory 写入失败", "WriteProcessMemory failed").to_string());
    }
    if !restored {
        return Err(format!(
            "VirtualProtectEx(restore): {}",
            std::io::Error::last_os_error()
        ));
    }
    if FlushInstructionCache(process, addr, data.len()) == 0 {
        return Err(format!(
            "FlushInstructionCache: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

struct CachedLayout {
    len: u64,
    modified: Option<SystemTime>,
    result: std::result::Result<RuntimeLayout, String>,
}

pub struct Engine {
    lang: Lang,
    layouts: HashMap<PathBuf, CachedLayout>,
}

impl Engine {
    pub fn new(lang: Lang) -> Self {
        Self {
            lang,
            layouts: HashMap::new(),
        }
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    fn fixed_matches(&self, process: HANDLE, base: u64, layout: &RuntimeLayout) -> bool {
        if layout.sites.is_empty() {
            return false;
        }
        for site in &layout.sites {
            let Some(rva) = site.patch_va.checked_sub(layout.preferred_base) else {
                return false;
            };
            let address = base.wrapping_add(rva);
            let Some(before) = read_exact(process, address, site.expected.len()) else {
                return false;
            };
            if classify(&site.expected, &site.replacement, &before).is_none() {
                return false;
            }
        }
        true
    }

    fn disk_layout(&mut self, path: &Path) -> std::result::Result<RuntimeLayout, String> {
        let meta = fs::metadata(path).map_err(|e| {
            format!(
                "{} {}: {e}",
                tr(self.lang, "读取 DLL 元数据失败", "failed to read DLL metadata"),
                path.display()
            )
        })?;
        let len = meta.len();
        let modified = meta.modified().ok();
        if let Some(cached) = self.layouts.get(path) {
            if cached.len == len && cached.modified == modified {
                return cached.result.clone();
            }
        }
        let result = (|| -> std::result::Result<RuntimeLayout, String> {
            let data = fs::read(path).map_err(|e| {
                format!(
                    "{} {}: {e}",
                    tr(self.lang, "读取 DLL 失败", "failed to read DLL"),
                    path.display()
                )
            })?;
            let img = PeImage::parse(data).map_err(|e| e.to_string())?;
            analyze_layout(&img, self.lang).map_err(|e| e.to_string())
        })();
        self.layouts.insert(
            path.to_path_buf(),
            CachedLayout {
                len,
                modified,
                result: result.clone(),
            },
        );
        result
    }

    fn layout_for_process(
        &mut self,
        process: HANDLE,
        base: u64,
        module_path: &Path,
    ) -> std::result::Result<RuntimeLayout, String> {
        let fixed = fixed_layout(self.lang);
        if self.fixed_matches(process, base, &fixed) {
            return Ok(fixed);
        }
        self.disk_layout(module_path)
    }
}

fn process_layout_info(pid: u32, path: &Path, layout: &RuntimeLayout, lang: Lang) -> LayoutInfo {
    LayoutInfo {
        pid,
        path: path.display().to_string(),
        label: layout.supports_lang(lang),
        source: layout.detected,
        vtable_rva: layout.vtable_rva,
        site_count: layout.sites.len(),
        notes: layout.notes.clone(),
    }
}

#[derive(Debug, Clone)]
struct ClassifiedSite {
    address: u64,
    before: Vec<u8>,
    already: bool,
    index: usize,
}

fn apply_sites(
    process: HANDLE,
    pid: u32,
    base: u64,
    layout: &RuntimeLayout,
    dry_run: bool,
    lang: Lang,
) -> (Vec<SiteResult>, std::result::Result<(), String>) {
    let mut classified = Vec::with_capacity(layout.sites.len());
    for (index, site) in layout.sites.iter().enumerate() {
        let Some(rva) = site.patch_va.checked_sub(layout.preferred_base) else {
            return (
                Vec::new(),
                Err(tr(lang, "补丁点 RVA 无效", "invalid patch-site RVA").to_string()),
            );
        };
        let address = base.wrapping_add(rva);
        let Some(before) = read_exact(process, address, site.expected.len()) else {
            return (
                Vec::new(),
                Err(format!(
                    "{} 0x{address:X}",
                    tr(lang, "读取补丁点失败", "failed to read patch site")
                )),
            );
        };
        let Some(already) = classify(&site.expected, &site.replacement, &before) else {
            return (
                Vec::new(),
                Err(format!(
                    "{} 0x{address:X}: {} / {} {}",
                    tr(lang, "补丁点字节与预期/已补丁态均不符，本进程未写入", "patch site bytes match neither expected nor patched state; process left untouched"),
                    hex(&before),
                    tr(lang, "预期", "expected"),
                    hex(&site.expected)
                )),
            );
        };
        classified.push(ClassifiedSite {
            address,
            before,
            already,
            index,
        });
    }

    let mut results: Vec<SiteResult> = classified
        .iter()
        .map(|c| {
            let site = &layout.sites[c.index];
            SiteResult {
                pid,
                va: c.address,
                description: site.description.clone(),
                before: c.before.clone(),
                after: if c.already {
                    Some(site.replacement.clone())
                } else {
                    None
                },
                already: c.already,
            }
        })
        .collect();

    if dry_run {
        return (results, Ok(()));
    }

    let mut written: Vec<usize> = Vec::new();
    for c in &classified {
        if c.already {
            continue;
        }
        let site = &layout.sites[c.index];
        if let Err(e) = unsafe { write_code(process, c.address, &site.replacement) } {
            rollback(process, layout, &classified, &written);
            return (results, Err(format!("0x{:X}: {e}", c.address)));
        }
        written.push(c.index);
    }

    for c in &classified {
        if c.already {
            continue;
        }
        let site = &layout.sites[c.index];
        let ok = read_exact(process, c.address, site.replacement.len()).as_deref()
            == Some(site.replacement.as_slice());
        if !ok {
            rollback(process, layout, &classified, &written);
            return (results, Err(format!("{} 0x{:X}", tr(lang, "写入后校验失败", "post-write verification failed"), c.address)));
        }
    }

    for c in &classified {
        if !c.already {
            results[c.index].after = Some(layout.sites[c.index].replacement.clone());
        }
    }
    (results, Ok(()))
}

fn rollback(
    process: HANDLE,
    layout: &RuntimeLayout,
    classified: &[ClassifiedSite],
    written: &[usize],
) {
    for index in written.iter().rev() {
        if let Some(c) = classified.iter().find(|x| x.index == *index) {
            let _ = unsafe { write_code(process, c.address, &c.before) };
        }
        let _ = &layout.sites[*index];
    }
}

fn clear_objects(
    process: HANDLE,
    pid: u32,
    base: u64,
    layout: &RuntimeLayout,
    dry_run: bool,
    lang: Lang,
) -> std::result::Result<(Vec<Hit>, u64), String> {
    let vtable = base.wrapping_add(layout.vtable_rva);
    let needle = vtable.to_le_bytes();
    let mut hits = Vec::new();
    let mut address = 0usize;
    let mut scanned: u64 = 0;
    let mut reported = 0usize;
    let mut write_errors = 0usize;
    while address < 0x7fff_ffff_ffffusize && scanned < MAX_SCAN_BYTES {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let queried = unsafe {
            VirtualQueryEx(
                process,
                address as *const c_void,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 {
            break;
        }
        let start = mbi.BaseAddress as usize;
        let size = mbi.RegionSize;
        if size == 0 {
            break;
        }
        let end = start.saturating_add(size);
        if mbi.State == MEM_COMMIT
            && mbi.Type == MEM_PRIVATE
            && readable(mbi.Protect)
        {
            let mut pos = start;
            let mut carry: Vec<u8> = Vec::new();
            while pos < end && scanned < MAX_SCAN_BYTES {
                let want = CHUNK.min(end - pos);
                let Some(data) = read_exact(process, pos as u64, want) else {
                    break;
                };
                scanned += data.len() as u64;
                let mut buf = Vec::with_capacity(carry.len() + data.len());
                buf.extend_from_slice(&carry);
                buf.extend_from_slice(&data);
                let base_addr = pos.saturating_sub(carry.len());
                let mut from = 0usize;
                while let Some(found) = memchr::memmem::find(&buf[from..], &needle) {
                    let at = from + found;
                    let object = base_addr + at;
                    if object & 7 == 0 {
                        if let Some(head) = read_exact(process, object as u64, 0x20) {
                            if head[..needle.len()] == needle {
                                let before = head[FLAG_OFFSET];
                                let mut after = None;
                                if !dry_run && before != 0 {
                                    if write_all(process, object as u64 + FLAG_OFFSET as u64, &[0u8]) {
                                        after = read_exact(process, object as u64 + FLAG_OFFSET as u64, 1)
                                            .and_then(|b| b.first().copied());
                                        if after != Some(0) {
                                            write_errors += 1;
                                        }
                                    } else {
                                        write_errors += 1;
                                    }
                                }
                                if reported < MAX_REPORT_HITS {
                                    hits.push(Hit {
                                        pid,
                                        object: object as u64,
                                        before,
                                        after,
                                    });
                                    reported += 1;
                                }
                            }
                        }
                    }
                    from = at + 1;
                }
                let keep = needle.len().saturating_sub(1);
                if buf.len() > keep {
                    carry.clear();
                    carry.extend_from_slice(&buf[buf.len() - keep..]);
                } else {
                    carry = buf;
                }
                pos += data.len();
            }
        }
        address = end;
    }
    if write_errors > 0 {
        return Err(format!(
            "{} {}",
            tr(lang, "部分对象写入失败，数量", "failed to clear some objects, count"),
            write_errors
        ));
    }
    Ok((hits, scanned))
}

#[derive(Debug)]
struct ProcessOutcome {
    has_module: bool,
    sites: Vec<SiteResult>,
    hits: Vec<Hit>,
    errors: Vec<String>,
    layout: Option<LayoutInfo>,
    scanned: u64,
}

impl ProcessOutcome {
    fn empty(has_module: bool) -> Self {
        Self {
            has_module,
            sites: Vec::new(),
            hits: Vec::new(),
            errors: Vec::new(),
            layout: None,
            scanned: 0,
        }
    }
}

fn process_once(
    engine: &mut Engine,
    pid: u32,
    process: HANDLE,
    dry_run: bool,
) -> ProcessOutcome {
    let lang = engine.lang;
    let Some((base, module_path)) = module_info(process) else {
        return ProcessOutcome::empty(false);
    };
    let mut out = ProcessOutcome::empty(true);
    let layout = match engine.layout_for_process(process, base, &module_path) {
        Ok(l) => l,
        Err(e) => {
            out.errors.push(format!("PID {pid}: {e}"));
            return out;
        }
    };
    out.layout = Some(process_layout_info(pid, &module_path, &layout, lang));

    let (sites, result) = apply_sites(process, pid, base, &layout, dry_run, lang);
    out.sites = sites;
    if let Err(e) = result {
        out.errors.push(format!("PID {pid}: {e}"));
        return out;
    }

    match clear_objects(process, pid, base, &layout, dry_run, lang) {
        Ok((hits, scanned)) => {
            out.hits = hits;
            out.scanned = scanned;
        }
        Err(e) => out.errors.push(format!("PID {pid}: {e}")),
    }
    out
}

pub(crate) fn open_for(pid: u32, write: bool) -> Option<HANDLE> {
    let access = PROCESS_QUERY_INFORMATION
        | PROCESS_VM_READ
        | if write {
            PROCESS_VM_OPERATION | PROCESS_VM_WRITE
        } else {
            0
        };
    let process = unsafe { OpenProcess(access, 0, pid) };
    if process.is_null() {
        None
    } else {
        Some(process)
    }
}

fn aggregate(
    engine: &mut Engine,
    pids: Vec<u32>,
    dry_run: bool,
    explicit_pid: Option<u32>,
) -> Result<RuntimeReport> {
    let lang = engine.lang;
    let mut report = RuntimeReport {
        dry_run,
        lang,
        ..Default::default()
    };
    if pids.is_empty() {
        return Err(Error::NoTarget(
            tr(lang, "未找到 JianyingPro.exe 进程", "no JianyingPro.exe process found").to_string(),
        ));
    }
    let mut with_module = 0usize;
    let mut soft_errors = Vec::new();
    for pid in pids {
        report.pids.push(pid);
        let Some(process) = open_for(pid, !dry_run) else {
            soft_errors.push(format!(
                "PID {pid}: {}",
                tr(
                    lang,
                    "OpenProcess 失败（请以管理员身份运行本工具；剪映可能以更高权限运行）",
                    "OpenProcess failed (run this tool as administrator; JianyingPro may run with higher privileges)",
                )
            ));
            continue;
        };
        let outcome = process_once(engine, pid, process, dry_run);
        unsafe { CloseHandle(process) };
        if outcome.has_module {
            with_module += 1;
        }
        report.sites.extend(outcome.sites);
        report.hits.extend(outcome.hits);
        report.errors.extend(outcome.errors);
        if let Some(layout) = outcome.layout {
            report.layouts.push(layout);
        }
        report.scanned_bytes += outcome.scanned;
    }
    if with_module == 0 {
        let message = if let Some(pid) = explicit_pid {
            if let Some(first) = soft_errors.first() {
                first.clone()
            } else {
                format!(
                    "PID {pid}: {}",
                    tr(
                        lang,
                        "该进程是 JianyingPro.exe，但未加载 VECreator.dll（请先打开剪映并等待主界面出现）",
                        "this process is JianyingPro.exe but VECreator.dll is not loaded (start JianyingPro and wait for the main window)"
                    )
                )
            }
        } else {
            tr(
                lang,
                "未找到已加载 VECreator.dll 的 JianyingPro.exe；请先启动剪映并等到主界面出现",
                "no JianyingPro.exe with VECreator.dll loaded; start JianyingPro and wait for its main window",
            )
            .to_string()
        };
        return Err(Error::NoTarget(message));
    }
    let _ = soft_errors;
    Ok(report)
}

/// 单次执行：应用运行时内存补丁，并清零当前已存在的拦截对象。
pub fn execute(pid: Option<u32>, dry_run: bool, lang: Lang) -> Result<RuntimeReport> {
    let pids = match pid {
        Some(pid) => vec![pid],
        None => app_process_ids(),
    };
    let mut engine = Engine::new(lang);
    aggregate(&mut engine, pids, dry_run, pid)
}

/// 只读进程状态：显示布局来源与补丁点状态，不写内存、不扫描堆。
pub fn status(pid: Option<u32>, lang: Lang) -> StatusReport {
    let mut engine = Engine::new(lang);
    let mut processes = Vec::new();
    let mut errors = Vec::new();
    let mut soft_errors = Vec::new();
    let mut with_module = 0usize;
    let pids = match pid {
        Some(pid) => vec![pid],
        None => app_process_ids(),
    };
    for pid in pids {
        let Some(process) = open_for(pid, false) else {
            soft_errors.push(format!(
                "PID {pid}: {}",
                tr(
                    lang,
                    "OpenProcess 失败（请以管理员身份运行本工具；剪映可能以更高权限运行）",
                    "OpenProcess failed (run this tool as administrator; JianyingPro may run with higher privileges)",
                )
            ));
            continue;
        };
        let Some((base, path)) = module_info(process) else {
            unsafe { CloseHandle(process) };
            continue;
        };
        let mut info = ProcessStatus {
            pid,
            path: path.display().to_string(),
            ..Default::default()
        };
        match engine.layout_for_process(process, base, &path) {
            Ok(layout) => {
                info.layout_label = layout.supports_lang(lang);
                info.source = layout.detected;
                for site in &layout.sites {
                    let Some(rva) = site.patch_va.checked_sub(layout.preferred_base) else {
                        info.unknown += 1;
                        continue;
                    };
                    let address = base.wrapping_add(rva);
                    let actual = read_exact(process, address, site.expected.len());
                    match actual.as_deref().and_then(|b| classify(&site.expected, &site.replacement, b)) {
                        Some(true) => info.applied += 1,
                        Some(false) => info.pending += 1,
                        None => info.unknown += 1,
                    }
                }
            }
            Err(e) => info.error = Some(e),
        }
        with_module += 1;
        processes.push(info);
        unsafe { CloseHandle(process) };
    }
    if with_module == 0 {
        errors.extend(soft_errors);
    }
    StatusReport {
        processes,
        errors,
        lang,
    }
}

pub fn report_text(report: &RuntimeReport, lang: Lang) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "{}: {} ({} PID)\n",
        tr(lang, "操作", "operation"),
        tr(lang, "运行时内存补丁", "runtime memory patch"),
        report.pids.len()
    ));
    if report.dry_run {
        text.push_str(&format!("{}\n", tr(lang, "模式：只读检查（不写入）", "mode: dry-run (no writes)")));
    }
    for layout in &report.layouts {
        text.push_str(&format!(
            "PID {}  {}  {}\n  {}  vtable RVA=0x{:X}, {} {}\n",
            layout.pid,
            layout.label,
            layout.path,
            tr(lang, "布局", "layout"),
            layout.vtable_rva,
            tr(lang, "补丁点", "sites"),
            layout.site_count
        ));
        for note in &layout.notes {
            text.push_str(&format!("  - {note}\n"));
        }
    }
    if !report.sites.is_empty() {
        text.push_str(&format!(
            "{}: {}\n",
            tr(lang, "代码补丁点", "code sites"),
            report.sites.len()
        ));
        for site in &report.sites {
            let state = if let Some(after) = &site.after {
                format!("{} -> {}", hex(&site.before), hex(after))
            } else if site.already {
                tr(lang, "已是补丁态", "already patched").to_string()
            } else if report.dry_run {
                tr(lang, "待写入（dry-run）", "pending (dry-run)").to_string()
            } else {
                tr(lang, "未写入", "not written").to_string()
            };
            text.push_str(&format!("  PID {} 0x{:X}: {}\n", site.pid, site.va, state));
            if !site.description.is_empty() {
                text.push_str(&format!("    [{}]\n", site.description));
            }
        }
    }
    text.push_str(&format!(
        "{}: {}  {}: {}\n",
        tr(lang, "命中对象", "matched objects"),
        report.hits.len(),
        tr(lang, "扫描字节", "scanned bytes"),
        report.scanned_bytes
    ));
    for hit in report.hits.iter().take(32) {
        let after = hit
            .after
            .map(|v| format!(" -> +0x18=0x{v:02X}"))
            .unwrap_or_default();
        text.push_str(&format!(
            "  PID {} 对象 0x{:X}: +0x18=0x{:02X}{}\n",
            hit.pid, hit.object, hit.before, after
        ));
    }
    if report.hits.len() > 32 {
        text.push_str(&format!(
            "  ... {} {}\n",
            report.hits.len() - 32,
            tr(lang, "更多（报告已截断）", "more (report truncated)")
        ));
    }
    for err in &report.errors {
        text.push_str(&format!("{}: {err}\n", tr(lang, "错误", "error")));
    }
    text
}

pub fn status_text(report: &StatusReport) -> String {
    let lang = report.lang;
    let mut text = String::new();
    if report.processes.is_empty() {
        text.push_str(&format!(
            "{}\n",
            tr(lang, "当前没有加载 VECreator.dll 的剪映专业版进程。", "no JianyingPro process with VECreator.dll loaded.")
        ));
    }
    for p in &report.processes {
        text.push_str(&format!(
            "PID {}  {}\n  {}: {}\n  {}: {}, {} {}, {} {}, {} {}\n",
            p.pid,
            p.path,
            tr(lang, "布局", "layout"),
            p.layout_label,
            tr(lang, "补丁点", "sites"),
            p.pending + p.applied + p.unknown,
            tr(lang, "已补", "applied"),
            p.applied,
            tr(lang, "待补", "pending"),
            p.pending,
            tr(lang, "未知", "unknown"),
            p.unknown
        ));
        if let Some(e) = &p.error {
            text.push_str(&format!("  {}: {e}\n", tr(lang, "错误", "error")));
        }
    }
    for e in &report.errors {
        text.push_str(&format!("{}: {e}\n", tr(lang, "错误", "error")));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_expected_and_replacement() {
        let expected = [0x41, 0x0f, 0xb6, 0xd8];
        let replacement = [0x31, 0xdb, 0x90, 0x90];
        assert_eq!(classify(&expected, &replacement, &expected), Some(false));
        assert_eq!(classify(&expected, &replacement, &replacement), Some(true));
        assert_eq!(classify(&expected, &replacement, &[0x90; 4]), None);
    }

    #[test]
    fn fixed_layout_has_expected_five_sites() {
        let layout = fixed_layout(Lang::En);
        assert!(layout.is_fixed_build());
        assert_eq!(layout.sites.len(), 5);
    }
}
