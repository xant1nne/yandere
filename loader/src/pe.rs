// Config: PE32+ x64 only; parser never maps or executes input bytes.
const PE64_MAGIC: u16 = 0x20b;
const AMD64: u16 = 0x8664;
const MAX_SECTIONS: usize = 96;
fn u16_at(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(p..p.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(p..p.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// Returns `(nt_offset, time_date_stamp, size_of_image)` for a valid PE32+ x64 image.
pub fn header_identity(bytes: &[u8]) -> Option<(usize, u32, u32)> {
    if bytes.get(..2)? != b"MZ" {
        return None;
    }
    let nt = u32_at(bytes, 0x3c)? as usize;
    if bytes.get(nt..nt.checked_add(4)?)? != b"PE\0\0" || u16_at(bytes, nt + 4)? != AMD64 {
        return None;
    }
    let optional_size = u16_at(bytes, nt + 20)? as usize;
    let optional = nt.checked_add(24)?;
    if optional_size < 240 || u16_at(bytes, optional)? != PE64_MAGIC {
        return None;
    }
    let timestamp = u32_at(bytes, nt + 8)?;
    let size_of_image = u32_at(bytes, optional + 56)?;
    Some((nt, timestamp, size_of_image))
}

/// Names of DLLs imported by a PE32+ x64 image. Malformed or truncated input
/// yields an empty list; never maps or executes the image.
pub fn import_libraries(bytes: &[u8]) -> Vec<String> {
    fn cstr(bytes: &[u8], p: usize) -> Option<String> {
        let rest = bytes.get(p..)?;
        let end = rest.iter().position(|&c| c == 0)?;
        if end == 0 || end > 4096 {
            return None;
        }
        String::from_utf8(rest[..end].to_vec()).ok()
    }
    let Some((nt, _, image_size)) = header_identity(bytes) else {
        return Vec::new();
    };
    let image_size = image_size as usize;
    let Some(count) = u16_at(bytes, nt + 6).map(usize::from) else {
        return Vec::new();
    };
    let Some(optional_size) = u16_at(bytes, nt + 20).map(usize::from) else {
        return Vec::new();
    };
    if count == 0 || count > MAX_SECTIONS || optional_size < 240 {
        return Vec::new();
    }
    let optional = nt + 24;
    let (Some(headers), Some(import_rva), Some(import_size)) = (
        u32_at(bytes, optional + 60).map(|v| v as usize),
        u32_at(bytes, optional + 120).map(|v| v as usize),
        u32_at(bytes, optional + 124).map(|v| v as usize),
    ) else {
        return Vec::new();
    };
    if import_rva == 0 || import_size < 20 || headers > bytes.len() || headers > image_size {
        return Vec::new();
    }
    let table = optional + optional_size;
    let mut sections = Vec::new();
    for i in 0..count {
        let p = table + i * 40;
        let (Some(va), Some(raw_size), Some(raw), Some(virtual_size)) = (
            u32_at(bytes, p + 12).map(|v| v as usize),
            u32_at(bytes, p + 16).map(|v| v as usize),
            u32_at(bytes, p + 20).map(|v| v as usize),
            u32_at(bytes, p + 8).map(|v| v as usize),
        ) else {
            return Vec::new();
        };
        if va + raw_size.max(virtual_size) > image_size || raw + raw_size > bytes.len() {
            return Vec::new();
        }
        sections.push((va, raw_size.max(virtual_size), raw));
    }
    let offset = |rva: usize, size: usize| -> Option<usize> {
        let end = rva.checked_add(size)?;
        if end > image_size {
            return None;
        }
        if end <= headers {
            return Some(rva);
        }
        sections.iter().find_map(|&(va, len, raw)| {
            if rva >= va && end <= va.checked_add(len)? {
                raw.checked_add(rva - va)
            } else {
                None
            }
        })
    };
    let mut result = Vec::new();
    let Some(end) = import_rva.checked_add(import_size) else {
        return Vec::new();
    };
    let mut descriptor = import_rva;
    while descriptor + 20 <= end {
        let Some(at) = offset(descriptor, 20) else {
            break;
        };
        let (Some(lookup), Some(name_rva), Some(iat)) = (
            u32_at(bytes, at),
            u32_at(bytes, at + 12),
            u32_at(bytes, at + 16),
        ) else {
            break;
        };
        if lookup == 0 && name_rva == 0 && iat == 0 {
            break;
        }
        if name_rva != 0 {
            if let Some(name) = offset(name_rva as usize, 1).and_then(|p| cstr(bytes, p)) {
                result.push(name);
            }
        }
        descriptor += 20;
    }
    result
}

pub fn export_rva(bytes: &[u8], wanted: &str) -> Option<usize> {
    if bytes.get(..2)? != b"MZ" {
        return None;
    }
    let nt = u32_at(bytes, 0x3c)? as usize;
    if bytes.get(nt..nt.checked_add(4)?)? != b"PE\0\0" || u16_at(bytes, nt + 4)? != AMD64 {
        return None;
    }
    let count = u16_at(bytes, nt + 6)? as usize;
    let optional_size = u16_at(bytes, nt + 20)? as usize;
    let optional = nt.checked_add(24)?;
    if optional_size < 240
        || count == 0
        || count > MAX_SECTIONS
        || u16_at(bytes, optional)? != PE64_MAGIC
    {
        return None;
    }
    bytes.get(optional..optional.checked_add(optional_size)?)?;
    let image_size = u32_at(bytes, optional + 56)? as usize;
    let headers = u32_at(bytes, optional + 60)? as usize;
    if headers > bytes.len() || headers > image_size || u32_at(bytes, optional + 108)? < 1 {
        return None;
    }
    let table = optional.checked_add(optional_size)?;
    if table.checked_add(count.checked_mul(40)?)? > headers {
        return None;
    }
    let mut sections = Vec::new();
    for i in 0..count {
        let p = table + i * 40;
        let va = u32_at(bytes, p + 12)? as usize;
        let size = u32_at(bytes, p + 16)? as usize;
        let raw = u32_at(bytes, p + 20)? as usize;
        let virtual_size = u32_at(bytes, p + 8)? as usize;
        if va.checked_add(size.max(virtual_size))? > image_size
            || raw.checked_add(size)? > bytes.len()
        {
            return None;
        }
        sections.push((va, size, raw));
    }
    let offset = |rva: usize, size: usize| -> Option<usize> {
        let end = rva.checked_add(size)?;
        if end > image_size {
            return None;
        }
        if end <= headers {
            return Some(rva);
        }
        sections.iter().find_map(|&(va, len, raw)| {
            if rva >= va && end <= va.checked_add(len)? {
                raw.checked_add(rva - va)
            } else {
                None
            }
        })
    };
    let export = u32_at(bytes, optional + 112)? as usize;
    let export_size = u32_at(bytes, optional + 116)? as usize;
    if export == 0 || export_size < 40 {
        return None;
    }
    let export_end = export.checked_add(export_size)?;
    if export_end > image_size {
        return None;
    }
    let dir = offset(export, 40)?;
    let functions = u32_at(bytes, dir + 20)? as usize;
    let names = u32_at(bytes, dir + 24)? as usize;
    if names > functions {
        return None;
    }
    let function_table = offset(u32_at(bytes, dir + 28)? as usize, functions.checked_mul(4)?)?;
    let name_table = offset(u32_at(bytes, dir + 32)? as usize, names.checked_mul(4)?)?;
    let ordinal_table = offset(u32_at(bytes, dir + 36)? as usize, names.checked_mul(2)?)?;
    let needed = wanted.len().checked_add(1)?;
    for i in 0..names {
        let name_rva = u32_at(bytes, name_table + i * 4)? as usize;
        let Some(name_offset) = offset(name_rva, needed) else {
            continue;
        };
        let Some(slice) = bytes.get(name_offset..name_offset + wanted.len()) else {
            continue;
        };
        if slice != wanted.as_bytes() || bytes.get(name_offset + wanted.len()) != Some(&0) {
            continue;
        }
        let ordinal = u16_at(bytes, ordinal_table + i * 2)? as usize;
        if ordinal >= functions {
            return None;
        }
        let rva = u32_at(bytes, function_table + ordinal * 4)? as usize;
        if rva == 0 || rva >= image_size || (export..export_end).contains(&rva) {
            return None;
        }
        return Some(rva);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_truncated_and_invalid_images_without_panicking() {
        for n in 0..512 {
            assert_eq!(export_rva(&vec![0xff; n], "YANDERE_INIT_STATUS"), None);
        }
        let mut b = vec![0; 512];
        b[..2].copy_from_slice(b"MZ");
        b[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(export_rva(&b, "x"), None);
        assert!(import_libraries(&b).is_empty());
        let runtime = std::fs::read(env!("YANDERE_STD_PATH")).unwrap();
        let imports = import_libraries(&runtime);
        assert!(imports
            .iter()
            .any(|name| name.eq_ignore_ascii_case("kernel32.dll")));
        assert!(imports
            .iter()
            .any(|name| name.eq_ignore_ascii_case("ntdll.dll")));
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    fn put32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn put16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    fn image() -> Vec<u8> {
        let mut b = vec![0; 1024];
        b[..2].copy_from_slice(b"MZ");
        put32(&mut b, 0x3c, 0x80);
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut b, 0x84, AMD64);
        put16(&mut b, 0x86, 1);
        put16(&mut b, 0x94, 240);
        put16(&mut b, 0x98, PE64_MAGIC);
        put32(&mut b, 0x98 + 56, 0x2000);
        put32(&mut b, 0x98 + 60, 512);
        put32(&mut b, 0x98 + 108, 16);
        put32(&mut b, 0x98 + 112, 0x1000);
        put32(&mut b, 0x98 + 116, 0x100);
        let section = 0x98 + 240;
        put32(&mut b, section + 8, 512);
        put32(&mut b, section + 12, 0x1000);
        put32(&mut b, section + 16, 512);
        put32(&mut b, section + 20, 512);
        put32(&mut b, 512 + 20, 1);
        put32(&mut b, 512 + 24, 1);
        put32(&mut b, 512 + 28, 0x1040);
        put32(&mut b, 512 + 32, 0x1044);
        put32(&mut b, 512 + 36, 0x1048);
        put32(&mut b, 576, 0x1100);
        put32(&mut b, 580, 0x1050);
        put16(&mut b, 584, 0);
        let name = b"YANDERE_INIT_STATUS\0";
        b[592..592 + name.len()].copy_from_slice(name);
        b
    }
    #[test]
    fn locates_data_export_and_rejects_remote_section_overrun() {
        let mut bytes = image();
        assert_eq!(export_rva(&bytes, "YANDERE_INIT_STATUS"), Some(0x1100));
        assert_eq!(export_rva(&bytes, "missing"), None);
        put32(&mut bytes, 0x98 + 240 + 12, 0x1fff);
        assert_eq!(export_rva(&bytes, "YANDERE_INIT_STATUS"), None);
    }
    #[test]
    fn forwarded_exports_and_invalid_ordinals_are_rejected() {
        let mut bytes = image();
        put32(&mut bytes, 576, 0x1001);
        assert_eq!(export_rva(&bytes, "YANDERE_INIT_STATUS"), None);
        let mut bytes = image();
        put16(&mut bytes, 584, 1);
        assert_eq!(export_rva(&bytes, "YANDERE_INIT_STATUS"), None);
    }
}
