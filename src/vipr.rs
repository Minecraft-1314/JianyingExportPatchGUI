//! Runtime layout discovery for the JianyingPro export-limit gate.
//!
//! The known 12.1.0.15067 build is handled by verified fixed RVAs. For newer
//! builds that keep the same C++ class structure, the layout can still be
//! rediscovered from RTTI, the complete-object locator, the vtable and the
//! constructor's `vipBlock` flag pair. Anything ambiguous is rejected.

use crate::error::{Error, Result};
use crate::i18n::Lang;
use crate::pe::{FunctionRange, PeImage};

pub const SUPPORTED_VERSION: &str = "12.1.0.15067";
pub const PREFERRED_IMAGE_BASE: u64 = 0x180000000;
const RTTI_NAME: &[u8] = b".?AVExportVipRightsViewModel@@";
const EXPECTED_VTABLE_VA: u64 = 0x1900673E8;
const FLAG_DISP: u8 = 0x18;
const FLAG_WINDOW: usize = 512;
const PATCH_LEN: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteKind {
    Constructor,
    CallSite,
    SetterStore,
}

#[derive(Debug, Clone)]
pub struct SiteTemplate {
    pub patch_va: u64,
    pub expected: Vec<u8>,
    pub replacement: Vec<u8>,
    pub kind: SiteKind,
    pub description: String,
}

impl SiteTemplate {
    pub fn is_known_fixed(&self) -> bool {
        self.kind != SiteKind::SetterStore
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeLayout {
    pub class_name: &'static str,
    pub preferred_base: u64,
    pub vtable_rva: u64,
    pub vtable_va: u64,
    pub constructor_va: u64,
    pub flag_store_va: u64,
    pub sites: Vec<SiteTemplate>,
    pub detected: &'static str,
    pub notes: Vec<String>,
}

impl RuntimeLayout {
    pub fn is_fixed_build(&self) -> bool {
        self.detected == "12.1.0.15067"
    }

    pub fn supports_lang(&self, lang: Lang) -> String {
        match self.detected {
            "12.1.0.15067" => match lang {
                Lang::Zh => format!("已验证结构 {SUPPORTED_VERSION}"),
                Lang::En => format!("verified layout {SUPPORTED_VERSION}"),
            },
            _ => match lang {
                Lang::Zh => "按 RTTI/虚表/构造函数结构向上兼容".to_string(),
                Lang::En => "upward-compatible via RTTI/vtable/constructor structure".to_string(),
            },
        }
    }
}

#[derive(Debug, Clone)]
struct FlagSite {
    store_va: u64,
    patch_va: u64,
    flag_disp: u8,
    expected: Vec<u8>,
    replacement: Vec<u8>,
}

/// 12.1.0.15067 的 5 个已动态验证补丁点（构造器 + 4 个 vipBlock 写回调用点）。
/// 这些地址相对镜像首选基址 0x180000000。
struct FixedSpec {
    rva: u64,
    expected: &'static [u8],
    replacement: &'static [u8],
    kind: SiteKind,
    zh: &'static str,
    en: &'static str,
}

const FIXED_SPECS: [FixedSpec; 5] = [
    FixedSpec {
        rva: 0x840D6E4,
        expected: &[0x41, 0x0F, 0xB6, 0xD8],
        replacement: &[0x31, 0xDB, 0x90, 0x90],
        kind: SiteKind::Constructor,
        zh: "构造器：movzx ebx,r8b → xor ebx,ebx; nop; nop",
        en: "constructor: movzx ebx,r8b -> xor ebx,ebx; nop; nop",
    },
    FixedSpec {
        rva: 0x3E7EDF7,
        expected: &[0xB2, 0x01],
        replacement: &[0x31, 0xD2],
        kind: SiteKind::CallSite,
        zh: "调用点 1：mov dl,1 → xor edx,edx",
        en: "call site 1: mov dl,1 -> xor edx,edx",
    },
    FixedSpec {
        rva: 0x4A5DE57,
        expected: &[0x0F, 0xB6, 0x51, 0x10],
        replacement: &[0x31, 0xD2, 0x90, 0x90],
        kind: SiteKind::CallSite,
        zh: "调用点 2：movzx edx,[rcx+0x10] → 清零",
        en: "call site 2: movzx edx,[rcx+0x10] -> zero",
    },
    FixedSpec {
        rva: 0x50A2DDB,
        expected: &[0x0F, 0xB6, 0x50, 0x10],
        replacement: &[0x31, 0xD2, 0x90, 0x90],
        kind: SiteKind::CallSite,
        zh: "调用点 3：movzx edx,[rax+0x10] → 清零",
        en: "call site 3: movzx edx,[rax+0x10] -> zero",
    },
    FixedSpec {
        rva: 0x57BA869,
        expected: &[0x0F, 0xB6, 0x91, 0x01, 0x01, 0x00, 0x00],
        replacement: &[0x31, 0xD2, 0x90, 0x90, 0x90, 0x90, 0x90],
        kind: SiteKind::CallSite,
        zh: "调用点 4：movzx edx,[rcx+0x101] → 清零",
        en: "call site 4: movzx edx,[rcx+0x101] -> zero",
    },
];

fn fixed_site(spec: &FixedSpec, lang: Lang) -> SiteTemplate {
    SiteTemplate {
        patch_va: PREFERRED_IMAGE_BASE.wrapping_add(spec.rva),
        expected: spec.expected.to_vec(),
        replacement: spec.replacement.to_vec(),
        kind: spec.kind,
        description: match lang {
            Lang::Zh => spec.zh.to_string(),
            Lang::En => spec.en.to_string(),
        },
    }
}

/// 已验证的 12.1.0.15067 布局。调用方仍需逐字节校验进程当前内存。
pub fn fixed_layout(lang: Lang) -> RuntimeLayout {
    RuntimeLayout {
        class_name: "ExportVipRightsViewModel",
        preferred_base: PREFERRED_IMAGE_BASE,
        vtable_rva: 0x10067_3E8,
        vtable_va: EXPECTED_VTABLE_VA,
        constructor_va: 0x18840_D6B0,
        flag_store_va: 0x18840_D71E,
        sites: FIXED_SPECS.iter().map(|s| fixed_site(s, lang)).collect(),
        detected: "12.1.0.15067",
        notes: vec![
            match lang {
                Lang::Zh => "使用已验证的 12.1.0.15067 固定布局；所有补丁点在写入前逐字节校验".to_string(),
                Lang::En => "using the verified 12.1.0.15067 fixed layout; every site is byte-checked before writing".to_string(),
            },
        ],
    }
}

/// 从磁盘 VECreator.dll 按结构重新发现布局，不依赖版本号或文件哈希。
pub fn analyze_layout(img: &PeImage, lang: Lang) -> Result<RuntimeLayout> {
    let mut descriptors = Vec::new();
    for section in &img.sections {
        if section.is_executable() {
            continue;
        }
        let Some(buf) = section_bytes(img, section) else {
            continue;
        };
        let mut from = 0usize;
        while let Some(pos) = find_bytes_from(buf, RTTI_NAME, from) {
            let name_off = section.raw_pointer as usize + pos;
            if name_off >= 16 {
                let td_off = name_off - 16;
                if let Some(rva) = offset_to_rva(img, td_off) {
                    descriptors.push((rva, img.image_base + rva as u64));
                }
            }
            from = pos + 1;
        }
    }
    if descriptors.is_empty() {
        return Err(Error::Validation(lang.pick(
            "未找到 ExportVipRightsViewModel 的 RTTI 类型描述符，版本结构不兼容",
            "RTTI type descriptor for ExportVipRightsViewModel was not found; unsupported structure",
        ).to_string()));
    }

    let mut last_error = String::new();
    for (td_rva, td_va) in descriptors {
        let Some((_col_rva, col_va)) = find_col(img, td_rva) else {
            last_error = lang.pick(
                "找到类型描述符，但未找到自引用的 CompleteObjectLocator",
                "type descriptor found, but no self-referencing CompleteObjectLocator",
            ).to_string();
            continue;
        };
        let Some(vtable_va) = find_vtable(img, col_va) else {
            last_error = lang.pick(
                "找到 CompleteObjectLocator，但未找到有效虚表",
                "CompleteObjectLocator found, but no valid vtable",
            ).to_string();
            continue;
        };
        match find_constructor(img, vtable_va) {
            Ok((constructor, site)) => {
                let mut sites = Vec::new();
                sites.push(SiteTemplate {
                    patch_va: site.patch_va,
                    expected: site.expected.clone(),
                    replacement: site.replacement.clone(),
                    kind: SiteKind::Constructor,
                    description: match lang {
                        Lang::Zh => "构造器：清零 vipBlock 参数寄存器 r32".to_string(),
                        Lang::En => "constructor: zero the vipBlock argument register r32".to_string(),
                    },
                });
                // 优先尝试与 12.1 相同的“调用点”方式；若结构与已知版本不同，
                // 退回到对 setter 的唯一 +0x18 字节写进行 NOP，绝不猜测多个目标。
                match find_setter_stores(img, constructor, site.flag_disp) {
                    Ok(stores) if stores.len() == 1 => {
                        for store in stores {
                            sites.push(SiteTemplate {
                                patch_va: store.va,
                                expected: store.bytes.clone(),
                                replacement: vec![0x90; store.bytes.len()],
                                kind: SiteKind::SetterStore,
                                description: match lang {
                                    Lang::Zh => format!(
                                        "写回 setter 的 +{:#x} 标志写入改为 NOP（结构回退）",
                                        site.flag_disp
                                    ),
                                    Lang::En => format!(
                                        "NOP the setter's +{:#x} flag store (structural fallback)",
                                        site.flag_disp
                                    ),
                                },
                            });
                        }
                    }
                    Ok(_) => {
                        last_error = lang.pick(
                            "构造器已定位，但 vipBlock 写回 setter 不唯一，拒绝猜测",
                            "constructor located, but the vipBlock setter is ambiguous; refusing to guess",
                        ).to_string();
                        continue;
                    }
                    Err(e) => {
                        last_error = e;
                        continue;
                    }
                }
                return Ok(RuntimeLayout {
                    class_name: "ExportVipRightsViewModel",
                    preferred_base: img.image_base,
                    vtable_rva: vtable_va.saturating_sub(img.image_base),
                    vtable_va,
                    constructor_va: constructor.begin,
                    flag_store_va: site.store_va,
                    sites,
                    detected: "structural",
                    notes: vec![
                        format!(
                            "RTTI/vtable：类型描述符 0x{td_va:X}，COL 0x{col_va:X}，虚表 0x{vtable_va:X}"
                        ),
                        format!(
                            "构造器 0x{:X}-0x{:X}，标志写入 0x{:X}",
                            constructor.begin, constructor.end, site.store_va
                        ),
                        lang.pick(
                            "该版本走结构回退：构造器 + setter 的字节写入 NOP；请先 dry-run 观察",
                            "this build uses the structural fallback: constructor + NOP of the setter's byte store; dry-run first",
                        ).to_string(),
                    ],
                });
            }
            Err(e) => last_error = e,
        }
    }
    Err(Error::Validation(if last_error.is_empty() {
        lang.pick(
            "未能从 RTTI/COL/虚表定位构造器",
            "could not locate the constructor from RTTI/COL/vtable",
        ).to_string()
    } else {
        last_error
    }))
}

#[derive(Debug, Clone)]
struct FoundStore {
    va: u64,
    bytes: Vec<u8>,
}

/// 在非构造器函数中查找唯一的 setter：函数前 160 字节内对 `[rcx+disp]`、
/// `[rcx+disp+1]`、`[rcx+disp+2]`、`[rcx+disp+3]` 的字节写入来自至少三个不同的
/// 源寄存器（4 个独立 bool 参数），且同一函数还写入 `[rcx+disp+0x18]`。这条
/// 组合特征只命中独立的 bool setter，不会命中把 bool 结构体逐字节复制的函数；
/// 候选不唯一时拒绝猜测。
fn find_setter_stores(
    img: &PeImage,
    constructor: FunctionRange,
    disp: u8,
) -> std::result::Result<Vec<FoundStore>, String> {
    let targets = [disp, disp.wrapping_add(1), disp.wrapping_add(2), disp.wrapping_add(3)];
    let extra = disp.wrapping_add(0x18);
    let mut candidates = Vec::new();
    for function in &img.functions {
        if function.begin == constructor.begin || function.size() < 24 || function.size() > 1024 {
            continue;
        }
        let Some(off) = img.va_to_offset(function.begin) else {
            continue;
        };
        let size = function.size().min(160) as usize;
        let Some(end) = off.checked_add(size) else { continue };
        let Some(bytes) = img.data.get(off..end) else { continue };
        let mut found: [Option<(u8, FoundStore)>; 4] = [None, None, None, None];
        let mut has_extra = false;
        let mut i = 0usize;
        while i + 3 < bytes.len() {
            let start = i;
            let mut pos = i;
            let rex = if (0x40..=0x4f).contains(&bytes[pos]) {
                let r = bytes[pos];
                pos += 1;
                Some(r)
            } else {
                None
            };
            if bytes.get(pos).copied() != Some(0x88) {
                i += 1;
                continue;
            }
            let Some(&modrm) = bytes.get(pos + 1) else { break };
            // mod=01 (disp8), base must be RCX (rm=1 without REX.B), no SIB.
            if modrm & 0xc0 != 0x40 || modrm & 7 != 1 {
                i += 1;
                continue;
            }
            if rex.map(|r| r & 0x01 != 0).unwrap_or(false) {
                i += 1;
                continue;
            }
            let Some(&d) = bytes.get(pos + 2) else { break };
            let source = ((rex.unwrap_or(0) >> 2) & 1) << 3 | ((modrm >> 3) & 7);
            let len = pos + 3 - start;
            if let Some(idx) = targets.iter().position(|t| *t == d) {
                if found[idx].is_none() {
                    found[idx] = Some((source, FoundStore {
                        va: function.begin + start as u64,
                        bytes: bytes[start..start + len].to_vec(),
                    }));
                }
            } else if d == extra {
                has_extra = true;
            }
            i += 1;
        }
        if found.iter().all(|v| v.is_some()) && has_extra {
            let mut sources = found
                .iter()
                .filter_map(|v| v.as_ref().map(|(src, _)| *src))
                .collect::<Vec<_>>();
            sources.sort_unstable();
            sources.dedup();
            if sources.len() >= 3 {
                let stores = found
                    .into_iter()
                    .filter_map(|v| v.map(|(_, s)| s))
                    .filter(|s| {
                        let b = &s.bytes;
                        let op = b.iter().position(|x| *x == 0x88).unwrap_or(0);
                        b.get(op + 2).copied() == Some(disp)
                    })
                    .collect::<Vec<_>>();
                if stores.len() == 1 {
                    candidates.push(stores);
                }
            }
        }
    }
    if candidates.len() != 1 {
        return Err(format!(
            "setter 候选数 {}（要求恰好 1 个）",
            candidates.len()
        ));
    }
    Ok(candidates.remove(0))
}

/// 在给定字节中寻找 `mov [reg+disp], r8b`，再往前找与目标寄存器匹配的
/// `movzx r32, r8b`（未补丁）或 `xor r32, r32; nop; nop`（已补丁）。
fn flag_site_in_bytes(bytes: &[u8], base_va: u64) -> Option<FlagSite> {
    for i in 0..bytes.len() {
        let (rex, op_idx) = if (0x40..=0x4f).contains(&bytes[i]) {
            (Some(bytes[i]), i + 1)
        } else {
            (None, i)
        };
        let Some(op) = bytes.get(op_idx) else { break };
        if *op != 0x88 {
            continue;
        }
        let Some(&modrm) = bytes.get(op_idx + 1) else { continue };
        if modrm & 0xc0 != 0x40 {
            continue;
        }
        let Some(&disp) = bytes.get(op_idx + 2) else { continue };
        if disp != FLAG_DISP {
            continue;
        }
        if rex.map(|r| r & 0x04 != 0).unwrap_or(false) {
            continue;
        }
        let reg_low = (modrm >> 3) & 7;
        let expected = [0x41, 0x0f, 0xb6, 0xc0 | (reg_low << 3)];
        let replacement = [0x31, 0xc0 | (reg_low << 3) | reg_low, 0x90, 0x90];
        let store_va = base_va + i as u64;

        let lo = i.saturating_sub(FLAG_WINDOW);
        let Some(hi) = i.checked_sub(PATCH_LEN) else { continue };
        for j in (lo..=hi).rev() {
            let Some(window) = bytes.get(j..j + PATCH_LEN) else { continue };
            if window == expected {
                return Some(FlagSite {
                    store_va,
                    patch_va: base_va + j as u64,
                    flag_disp: disp,
                    expected: expected.to_vec(),
                    replacement: replacement.to_vec(),
                });
            }
            if window == replacement {
                return Some(FlagSite {
                    store_va,
                    patch_va: base_va + j as u64,
                    flag_disp: disp,
                    expected: expected.to_vec(),
                    replacement: replacement.to_vec(),
                });
            }
        }
    }
    None
}

fn find_constructor(
    img: &PeImage,
    vtable_va: u64,
) -> std::result::Result<(FunctionRange, FlagSite), String> {
    let mut found: Vec<(FunctionRange, FlagSite)> = Vec::new();
    for section in img.executable_sections() {
        let Some(buf) = section_bytes(img, section) else { continue };
        if buf.len() < 8 {
            continue;
        }
        let base_va = img.image_base + section.virtual_address as u64;
        let limit = buf.len() - 8;
        for i in 0..=limit {
            let rex = buf[i];
            if rex != 0x48 && rex != 0x4c {
                continue;
            }
            if buf[i + 1] != 0x8d {
                continue;
            }
            if buf[i + 2] & 0xc7 != 0x05 {
                continue; // lea r64, [rip+disp32]
            }
            let disp = i32::from_le_bytes([buf[i + 3], buf[i + 4], buf[i + 5], buf[i + 6]]);
            let va = base_va + i as u64;
            let target = (va as i128 + 7 + disp as i128) as i128;
            if target != vtable_va as i128 {
                continue;
            }
            let Some(function) = img.function_at(va) else { continue };
            if let Some(site) = find_flag_site(img, function) {
                found.push((*function, site));
            }
        }
    }
    found.sort_by_key(|(f, _)| f.begin);
    found.dedup_by_key(|(f, _)| f.begin);
    match found.len() {
        0 => Err(format!(
            "未找到引用虚表 0x{vtable_va:X} 且含 +0x{FLAG_DISP:X} 标志写入的函数"
        )),
        1 => Ok(found.remove(0)),
        n => Err(format!("找到 {n} 个候选构造器，拒绝猜测")),
    }
}

fn find_flag_site(img: &PeImage, function: &FunctionRange) -> Option<FlagSite> {
    let start = img.va_to_offset(function.begin)?;
    let size = usize::try_from(function.size()).ok()?;
    let end = start.checked_add(size)?;
    let bytes = img.data.get(start..end)?;
    let site = flag_site_in_bytes(bytes, function.begin)?;
    let _ = start;
    Some(site)
}

fn find_col(img: &PeImage, td_rva: u32) -> Option<(u32, u64)> {
    let needle = td_rva.to_le_bytes();
    for section in &img.sections {
        if section.is_executable() {
            continue;
        }
        let Some(buf) = section_bytes(img, section) else { continue };
        let mut from = 0usize;
        while let Some(pos) = find_bytes_from(buf, &needle, from) {
            if pos >= 12 {
                let col_off = section.raw_pointer as usize + pos - 12;
                if let Some(b) = img.data.get(col_off..col_off + 24) {
                    let sig = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    let offset = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                    let cd_offset = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
                    let ptd = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
                    let pclass = u32::from_le_bytes([b[16], b[17], b[18], b[19]]);
                    let self_rva = u32::from_le_bytes([b[20], b[21], b[22], b[23]]);
                    if (sig == 0 || sig == 1)
                        && offset == 0
                        && cd_offset == 0
                        && ptd == td_rva
                        && img.rva_to_offset(pclass).is_some()
                    {
                        if let Some(col_rva) = offset_to_rva(img, col_off) {
                            if self_rva == col_rva {
                                return Some((col_rva, img.image_base + col_rva as u64));
                            }
                        }
                    }
                }
            }
            from = pos + 1;
        }
    }
    None
}

fn find_vtable(img: &PeImage, col_va: u64) -> Option<u64> {
    let needle = col_va.to_le_bytes();
    for section in &img.sections {
        if section.is_executable() {
            continue;
        }
        let Some(buf) = section_bytes(img, section) else { continue };
        let mut from = 0usize;
        while let Some(pos) = find_bytes_from(buf, &needle, from) {
            let q_off = section.raw_pointer as usize + pos;
            let vtable_off = q_off.checked_add(8)?;
            if vtable_off + 8 <= img.data.len() {
                if let Some(rva) = offset_to_rva(img, vtable_off) {
                    let slot0 = u64::from_le_bytes([
                        img.data[vtable_off],
                        img.data[vtable_off + 1],
                        img.data[vtable_off + 2],
                        img.data[vtable_off + 3],
                        img.data[vtable_off + 4],
                        img.data[vtable_off + 5],
                        img.data[vtable_off + 6],
                        img.data[vtable_off + 7],
                    ]);
                    if is_executable_va(img, slot0) {
                        return Some(img.image_base + rva as u64);
                    }
                }
            }
            from = pos + 1;
        }
    }
    None
}

fn section_bytes<'a>(img: &'a PeImage, section: &crate::pe::Section) -> Option<&'a [u8]> {
    let start = section.raw_pointer as usize;
    let end = start.checked_add(section.raw_size as usize)?;
    if start >= end || end > img.data.len() {
        return None;
    }
    img.data.get(start..end)
}

fn offset_to_rva(img: &PeImage, off: usize) -> Option<u32> {
    for section in &img.sections {
        let start = section.raw_pointer as usize;
        let end = start.checked_add(section.raw_size as usize)?;
        if off >= start && off < end {
            let rva = section.virtual_address as u64 + (off - start) as u64;
            if rva <= u32::MAX as u64 {
                return Some(rva as u32);
            }
        }
    }
    None
}

fn is_executable_va(img: &PeImage, va: u64) -> bool {
    let Some(off) = img.va_to_offset(va) else { return false };
    for section in &img.sections {
        let start = section.raw_pointer as usize;
        let end = start.saturating_add(section.raw_size as usize);
        if off >= start && off < end {
            return section.is_executable();
        }
    }
    false
}

fn find_bytes_from(buf: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= buf.len() || needle.len() > buf.len().saturating_sub(from) {
        return None;
    }
    memchr::memmem::find(&buf[from..], needle).map(|p| p + from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_layout_has_five_known_sites() {
        let layout = fixed_layout(Lang::Zh);
        assert_eq!(layout.sites.len(), 5);
        assert_eq!(layout.sites[0].patch_va, 0x18840D6E4);
        assert_eq!(layout.sites[0].expected, vec![0x41, 0x0F, 0xB6, 0xD8]);
        assert_eq!(layout.vtable_rva, 0x100673E8);
    }

    #[test]
    fn finds_normal_and_patched_flag_pair() {
        let mut bytes = vec![0x90u8; 64];
        bytes[8..12].copy_from_slice(&[0x41, 0x0f, 0xb6, 0xd8]);
        bytes[40..43].copy_from_slice(&[0x88, 0x5e, 0x18]);
        let site = flag_site_in_bytes(&bytes, 0x1000).expect("normal flag site");
        assert_eq!(site.patch_va, 0x1008);
        assert_eq!(site.store_va, 0x1028);
        assert_eq!(site.expected, vec![0x41, 0x0f, 0xb6, 0xd8]);
        assert_eq!(site.replacement, vec![0x31, 0xdb, 0x90, 0x90]);

        bytes[8..12].copy_from_slice(&[0x31, 0xdb, 0x90, 0x90]);
        let site = flag_site_in_bytes(&bytes, 0x1000).expect("patched flag site");
        assert_eq!(site.patch_va, 0x1008);
    }

    #[test]
    fn rejects_store_without_matching_load() {
        let mut bytes = vec![0x90u8; 64];
        bytes[8..12].copy_from_slice(&[0x41, 0x0f, 0xb6, 0xf9]);
        bytes[40..43].copy_from_slice(&[0x88, 0x5e, 0x18]);
        assert!(flag_site_in_bytes(&bytes, 0x1000).is_none());
    }
}
