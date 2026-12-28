use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub virtual_size: u32,
    pub virtual_address: u32,
    pub raw_size: u32,
    pub raw_pointer: u32,
    pub characteristics: u32,
}

impl Section {
    pub fn is_executable(&self) -> bool {
        self.characteristics & 0x2000_0000 != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionRange {
    pub begin: u64,
    pub end: u64,
}

impl FunctionRange {
    pub fn size(&self) -> u64 {
        self.end.saturating_sub(self.begin)
    }
}

#[derive(Debug, Clone)]
pub struct PeImage {
    pub data: Vec<u8>,
    pub image_base: u64,
    pub entry_point_rva: u32,
    pub number_of_sections: u16,
    pub timestamp: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub sections: Vec<Section>,
    pub exception_rva: u32,
    pub exception_size: u32,
    pub functions: Vec<FunctionRange>,
}

fn read_u16_at(data: &[u8], off: usize) -> Result<u16> {
    let end = off
        .checked_add(2)
        .ok_or_else(|| Error::Pe("字段偏移溢出".into()))?;
    let s = data
        .get(off..end)
        .ok_or_else(|| Error::Pe(format!("文件在偏移 {off:#x} 处被截断")))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_at(data: &[u8], off: usize) -> Result<u32> {
    let end = off
        .checked_add(4)
        .ok_or_else(|| Error::Pe("字段偏移溢出".into()))?;
    let s = data
        .get(off..end)
        .ok_or_else(|| Error::Pe(format!("文件在偏移 {off:#x} 处被截断")))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_at(data: &[u8], off: usize) -> Result<u64> {
    let end = off
        .checked_add(8)
        .ok_or_else(|| Error::Pe("字段偏移溢出".into()))?;
    let s = data
        .get(off..end)
        .ok_or_else(|| Error::Pe(format!("文件在偏移 {off:#x} 处被截断")))?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

impl PeImage {
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        if data.len() < 0x40 {
            return Err(Error::Pe("文件太小，不是有效的 PE".into()));
        }

        let pe_off = read_u32_at(&data, 0x3c)? as usize;
        let sig_end = pe_off
            .checked_add(4)
            .ok_or_else(|| Error::Pe("e_lfanew 溢出".into()))?;
        if data.get(pe_off..sig_end) != Some(b"PE\0\0".as_slice()) {
            return Err(Error::Pe("缺少 PE 签名".into()));
        }

        let coff_off = sig_end;
        let coff_end = coff_off
            .checked_add(20)
            .ok_or_else(|| Error::Pe("COFF 头溢出".into()))?;
        if coff_end > data.len() {
            return Err(Error::Pe("COFF 头被截断".into()));
        }

        let machine = read_u16_at(&data, coff_off)?;
        if machine != 0x8664 {
            return Err(Error::Pe(format!(
                "仅支持 x86-64 PE（Machine=0x{machine:04x}）"
            )));
        }
        let number_of_sections = read_u16_at(&data, coff_off + 2)?;
        if number_of_sections == 0 {
            return Err(Error::Pe("PE 没有节表".into()));
        }
        let timestamp = read_u32_at(&data, coff_off + 4)?;
        let size_of_optional = read_u16_at(&data, coff_off + 16)? as usize;

        let opt_off = coff_end;
        let opt_end = opt_off
            .checked_add(size_of_optional)
            .ok_or_else(|| Error::Pe("可选头长度溢出".into()))?;
        if opt_end > data.len() {
            return Err(Error::Pe("可选头被截断".into()));
        }
        if size_of_optional < 112 {
            return Err(Error::Pe(format!(
                "可选头过短（{size_of_optional} 字节），无法解析 PE32+ 字段"
            )));
        }

        let magic = read_u16_at(&data, opt_off)?;
        if magic != 0x20b {
            return Err(Error::Pe(format!(
                "仅支持 PE32+（Magic=0x{magic:04x}）"
            )));
        }

        let entry_point_rva = read_u32_at(&data, opt_off + 16)?;
        let image_base = read_u64_at(&data, opt_off + 24)?;
        let size_of_image = read_u32_at(&data, opt_off + 56)?;
        let size_of_headers = read_u32_at(&data, opt_off + 60)?;

        let number_of_rva = read_u32_at(&data, opt_off + 108)? as usize;
        let max_dirs = (size_of_optional - 112) / 8;
        let dirs = number_of_rva.min(max_dirs);

        let (exception_rva, exception_size) = if dirs > 3 {
            let base = opt_off + 112 + 3 * 8;
            (
                read_u32_at(&data, base)?,
                read_u32_at(&data, base + 4)?,
            )
        } else {
            (0, 0)
        };

        let sections_off = opt_end;
        let sections_bytes = (number_of_sections as usize)
            .checked_mul(40)
            .ok_or_else(|| Error::Pe("节表长度溢出".into()))?;
        let sections_end = sections_off
            .checked_add(sections_bytes)
            .ok_or_else(|| Error::Pe("节表偏移溢出".into()))?;
        if sections_end > data.len() {
            return Err(Error::Pe("节表被截断".into()));
        }

        let mut sections = Vec::with_capacity(number_of_sections as usize);
        for i in 0..number_of_sections as usize {
            let off = sections_off + i * 40;
            let name_bytes = &data[off..off + 8];
            let name = String::from_utf8_lossy(name_bytes)
                .trim_end_matches('\0')
                .trim()
                .to_string();
            let virtual_size = read_u32_at(&data, off + 8)?;
            let virtual_address = read_u32_at(&data, off + 12)?;
            let raw_size = read_u32_at(&data, off + 16)?;
            let raw_pointer = read_u32_at(&data, off + 20)?;
            let characteristics = read_u32_at(&data, off + 36)?;

            let raw_end = (raw_pointer as usize)
                .checked_add(raw_size as usize)
                .ok_or_else(|| Error::Pe(format!("节 {name} 原始范围溢出")))?;
            if raw_end > data.len() {
                return Err(Error::Pe(format!(
                    "节 {name} 的原始数据超出文件末尾（{raw_end:#x} > {:#x}）",
                    data.len()
                )));
            }

            sections.push(Section {
                name,
                virtual_size,
                virtual_address,
                raw_size,
                raw_pointer,
                characteristics,
            });
        }

        let mut img = PeImage {
            data,
            image_base,
            entry_point_rva,
            number_of_sections,
            timestamp,
            size_of_image,
            size_of_headers,
            sections,
            exception_rva,
            exception_size,
            functions: Vec::new(),
        };
        img.functions = img.parse_function_ranges()?;
        Ok(img)
    }

    fn parse_function_ranges(&self) -> Result<Vec<FunctionRange>> {
        if self.exception_rva == 0 || self.exception_size == 0 {
            return Ok(Vec::new());
        }
        let count = (self.exception_size / 12) as usize;
        if count == 0 {
            return Ok(Vec::new());
        }
        let total = count
            .checked_mul(12)
            .ok_or_else(|| Error::Pe("异常目录长度溢出".into()))?;
        let (off, _) = self
            .rva_range_to_offset(self.exception_rva, total as u32)
            .ok_or_else(|| {
                Error::Pe(format!(
                    "异常目录 .pdata 无法映射到文件（RVA {:#x}, 大小 {:#x}）",
                    self.exception_rva, self.exception_size
                ))
            })?;

        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let e = off + i * 12;
            let begin_rva = read_u32_at(&self.data, e)?;
            let end_rva = read_u32_at(&self.data, e + 4)?;
            if begin_rva < end_rva {
                out.push(FunctionRange {
                    begin: self.image_base + begin_rva as u64,
                    end: self.image_base + end_rva as u64,
                });
            }
        }
        out.sort_by_key(|f| (f.begin, f.end));
        out.dedup();
        Ok(out)
    }

    /// 将一段 RVA 区间映射到连续的原始文件字节。
    pub fn rva_range_to_offset(&self, rva: u32, size: u32) -> Option<(usize, usize)> {
        let start = rva as u64;
        let end = start.checked_add(size as u64)?;
        for s in &self.sections {
            let s_start = s.virtual_address as u64;
            let s_end = s_start.checked_add(s.raw_size as u64)?;
            if start >= s_start && end <= s_end {
                let delta = (start - s_start) as usize;
                let off = (s.raw_pointer as usize).checked_add(delta)?;
                let len = size as usize;
                if off.checked_add(len)? <= self.data.len() {
                    return Some((off, len));
                }
            }
        }
        None
    }

    pub fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        let r = rva as u64;
        for s in &self.sections {
            let start = s.virtual_address as u64;
            let end = start.checked_add(s.raw_size as u64)?;
            if r >= start && r < end {
                let delta = (r - start) as usize;
                let off = (s.raw_pointer as usize).checked_add(delta)?;
                if off < self.data.len() {
                    return Some(off);
                }
            }
        }
        None
    }

    pub fn va_to_offset(&self, va: u64) -> Option<usize> {
        let rva = va.checked_sub(self.image_base)?;
        if rva > u32::MAX as u64 {
            return None;
        }
        self.rva_to_offset(rva as u32)
    }

    /// 找到包含 va 的 .pdata 函数范围（优先取最小范围）。
    pub fn function_at(&self, va: u64) -> Option<&FunctionRange> {
        let idx = self.functions.partition_point(|f| f.begin <= va);
        let mut best: Option<&FunctionRange> = None;
        let mut i = idx;
        let mut checked = 0;
        while i > 0 && checked < 32 {
            i -= 1;
            checked += 1;
            let f = &self.functions[i];
            if f.begin <= va && va < f.end {
                match best {
                    None => best = Some(f),
                    Some(b) if f.size() < b.size() => best = Some(f),
                    _ => {}
                }
            }
        }
        best
    }

    pub fn executable_sections(&self) -> impl Iterator<Item = &Section> {
        self.sections.iter().filter(|s| s.is_executable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_tiny_file() {
        let err = PeImage::parse(vec![0u8; 10]).unwrap_err();
        assert!(matches!(err, Error::Pe(_)));
    }

    #[test]
    fn rejects_bad_signature() {
        let mut data = vec![0u8; 0x100];
        data[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        let err = PeImage::parse(data).unwrap_err();
        assert!(matches!(err, Error::Pe(_)), "unexpected: {err}");
    }
}
