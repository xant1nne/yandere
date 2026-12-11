// Config: PE64/AMD64 DLLs, <=256MiB, <=96 page-aligned sections; no game offsets.
const MAX_IMAGE: usize = 256 * 1024 * 1024;
const MAX_SECTIONS: usize = 96;
const MAX_NAME: usize = 4096;
const PAGE_SIZE: usize = 4096;
const RELOC_DIR64: u16 = 10;
pub struct Section {
    pub rva: usize,
    pub size: usize,
    pub flags: u32,
}
pub struct Image {
    pub bytes: Vec<u8>,
    pub preferred_base: u64,
    pub entry: usize,
    pub headers: usize,
    pub sections: Vec<Section>,
    directories: [(usize, usize); 16],
}
fn invalid() -> String {
    "invalid or unsupported PE64 DLL".into()
}
fn span(offset: usize, size: usize, limit: usize) -> Result<std::ops::Range<usize>, String> {
    let end = offset.checked_add(size).ok_or_else(invalid)?;
    if end > limit {
        return Err(invalid());
    }
    Ok(offset..end)
}
fn u16_at(b: &[u8], p: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(
        b[span(p, 2, b.len())?].try_into().unwrap(),
    ))
}
fn u32_at(b: &[u8], p: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(
        b[span(p, 4, b.len())?].try_into().unwrap(),
    ))
}
fn u64_at(b: &[u8], p: usize) -> Result<u64, String> {
    Ok(u64::from_le_bytes(
        b[span(p, 8, b.len())?].try_into().unwrap(),
    ))
}
impl Image {
    pub fn parse(file: &[u8]) -> Result<Self, String> {
        if file.get(..2) != Some(b"MZ") {
            return Err(invalid());
        }
        let nt = u32_at(file, 60)? as usize;
        if file.get(span(nt, 4, file.len())?) != Some(b"PE\0\0")
            || u16_at(file, nt + 4)? != 0x8664
            || u16_at(file, nt + 22)? & 0x2000 == 0
        {
            return Err(invalid());
        }
        let count = u16_at(file, nt + 6)? as usize;
        let optional_size = u16_at(file, nt + 20)? as usize;
        let op = nt.checked_add(24).ok_or_else(invalid)?;
        span(op, optional_size, file.len())?;
        if optional_size < 240
            || count == 0
            || count > MAX_SECTIONS
            || u16_at(file, op)? != 0x20b
            || u32_at(file, op + 32)? as usize != PAGE_SIZE
        {
            return Err(invalid());
        }
        let size = u32_at(file, op + 56)? as usize;
        let headers = u32_at(file, op + 60)? as usize;
        let entry = u32_at(file, op + 16)? as usize;
        if size == 0 || size > MAX_IMAGE || headers == 0 || entry >= size {
            return Err(invalid());
        }
        span(0, headers, size)?;
        span(0, headers, file.len())?;
        let table = op + optional_size;
        span(table, count * 40, headers)?;
        let mut bytes = vec![0u8; size];
        bytes[..headers].copy_from_slice(&file[..headers]);
        let mut sections: Vec<Section> = Vec::new();
        for i in 0..count {
            let s = table + i * 40;
            let rva = u32_at(file, s + 12)? as usize;
            let raw = u32_at(file, s + 20)? as usize;
            let raw_size = u32_at(file, s + 16)? as usize;
            let size = (u32_at(file, s + 8)? as usize).max(raw_size);
            let range = span(rva, size, bytes.len())?;
            let raw_range = span(raw, raw_size, file.len())?;
            if rva < headers
                || rva % PAGE_SIZE != 0
                || sections
                    .iter()
                    .any(|s| rva < s.rva + s.size && s.rva < range.end)
            {
                return Err(invalid());
            }
            bytes[rva..rva + raw_size].copy_from_slice(&file[raw_range]);
            sections.push(Section {
                rva,
                size,
                flags: u32_at(file, s + 36)?,
            });
        }
        let mut directories = [(0, 0); 16];
        let directory_count = u32_at(file, op + 108)? as usize;
        if directory_count > 16 {
            return Err(invalid());
        }
        for (i, d) in directories.iter_mut().enumerate().take(directory_count) {
            *d = (
                u32_at(file, op + 112 + i * 8)? as usize,
                u32_at(file, op + 116 + i * 8)? as usize,
            );
            if i != 4 && d.0 != 0 {
                span(d.0, d.1, size)?;
            }
        }
        // Delay imports require a delay-load helper registered with the OS loader.
        if directories[13].0 != 0 {
            return Err("delay imports are unsupported by this mapper".into());
        }
        let image = Self {
            bytes,
            preferred_base: u64_at(file, op + 24)?,
            entry,
            headers,
            sections,
            directories,
        };
        if entry != 0 && !image.executable(entry) {
            return Err("PE entry is not executable".into());
        }
        image.tls_callbacks(image.preferred_base)?; // Reject static TLS before allocation or target mutation.
        Ok(image)
    }
    pub fn executable(&self, rva: usize) -> bool {
        self.sections
            .iter()
            .any(|s| rva >= s.rva && rva < s.rva + s.size && s.flags & 0x20000000 != 0)
    }
    pub fn u64(&self, p: usize) -> Result<u64, String> {
        u64_at(&self.bytes, p)
    }
    pub fn patch_u64(&mut self, p: usize, value: u64) -> Result<(), String> {
        let r = span(p, 8, self.bytes.len())?;
        self.bytes[r].copy_from_slice(&value.to_le_bytes());
        Ok(())
    }
    pub fn cstr(&self, p: usize) -> Result<Vec<u8>, String> {
        let bytes = self.bytes.get(p..).ok_or_else(invalid)?;
        let end = bytes
            .iter()
            .take(MAX_NAME)
            .position(|b| *b == 0)
            .ok_or_else(invalid)?;
        if end == 0 {
            return Err(invalid());
        }
        Ok(bytes[..=end].to_vec())
    }
    pub fn relocate(&mut self, base: usize) -> Result<(), String> {
        let delta = (base as u64).wrapping_sub(self.preferred_base);
        if delta == 0 {
            return Ok(());
        }
        let (mut block, size) = self.directories[5];
        if block == 0 || size < 8 {
            return Err("relocation directory is missing".into());
        }
        let end = block + size;
        while block < end {
            span(block, 8, end)?;
            let page = u32_at(&self.bytes, block)? as usize;
            let len = u32_at(&self.bytes, block + 4)? as usize;
            if len < 8 || len % 2 != 0 {
                return Err("malformed relocation block".into());
            }
            span(block, len, end)?;
            for at in (block + 8..block + len).step_by(2) {
                let entry = u16_at(&self.bytes, at)?;
                match entry >> 12 {
                    0 => {}
                    RELOC_DIR64 => {
                        let p = page + (entry & 0xfff) as usize;
                        let value = self.u64(p)?.wrapping_add(delta);
                        self.patch_u64(p, value)?;
                    }
                    _ => return Err("unsupported relocation type".into()),
                }
            }
            block += len;
        }
        Ok(())
    }
    pub fn imports(&self) -> Result<Vec<(Vec<u8>, Vec<(usize, Import)>)>, String> {
        let (start, size) = self.directories[1];
        let mut result = Vec::new();
        if start == 0 {
            return Ok(result);
        }
        let end = start + size;
        let mut descriptor = start;
        while descriptor + 20 <= end {
            let lookup = u32_at(&self.bytes, descriptor)? as usize;
            let name = u32_at(&self.bytes, descriptor + 12)? as usize;
            let iat = u32_at(&self.bytes, descriptor + 16)? as usize;
            if lookup == 0 && name == 0 && iat == 0 {
                return Ok(result);
            }
            if name == 0 || iat == 0 {
                return Err("malformed import descriptor".into());
            }
            let mut imports = Vec::new();
            let mut cursor = if lookup == 0 { iat } else { lookup };
            let mut slot = iat;
            loop {
                let thunk = self.u64(cursor)?;
                if thunk == 0 {
                    break;
                }
                span(slot, 8, self.bytes.len())?;
                let symbol = if thunk & (1u64 << 63) != 0 {
                    Import::Ordinal((thunk & 0xffff) as u16)
                } else {
                    Import::Name(
                        self.cstr(
                            usize::try_from(thunk)
                                .map_err(|_| invalid())?
                                .checked_add(2)
                                .ok_or_else(invalid)?,
                        )?,
                    )
                };
                imports.push((slot, symbol));
                cursor += 8;
                slot += 8;
            }
            result.push((self.cstr(name)?, imports));
            descriptor += 20;
        }
        Err("unterminated import directory".into())
    }
    pub fn tls_callbacks(&self, base: u64) -> Result<Vec<usize>, String> {
        let (directory, size) = self.directories[9];
        if directory == 0 {
            return Ok(Vec::new());
        }
        if size < 40 {
            return Err("truncated TLS directory".into());
        }
        let start = self.u64(directory)?;
        let end = self.u64(directory + 8)?;
        let zero = u32_at(&self.bytes, directory + 32)?;
        if end < start || end != start || zero != 0 {
            return Err("static TLS template is unsupported; build payload with dynamic CRT and FLS dependencies".into());
        }
        let callbacks = self.u64(directory + 24)?;
        if callbacks == 0 {
            return Ok(Vec::new());
        }
        let mut cursor = usize::try_from(callbacks.checked_sub(base).ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let mut result = Vec::new();
        for _ in 0..1024 {
            let callback = self.u64(cursor)?;
            if callback == 0 {
                return Ok(result);
            }
            let rva = usize::try_from(callback.checked_sub(base).ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            if !self.executable(rva) {
                return Err("TLS callback is outside executable sections".into());
            }
            result.push(rva);
            cursor += 8;
        }
        Err("unterminated TLS callback array".into())
    }
    pub fn unwind(&self) -> Result<Option<(usize, usize)>, String> {
        let (rva, size) = self.directories[3];
        if rva == 0 {
            return Ok(None);
        }
        if size % 12 != 0 {
            return Err("malformed unwind directory".into());
        }
        Ok(Some((rva, size / 12)))
    }
}
pub enum Import {
    Name(Vec<u8>),
    Ordinal(u16),
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_headers_never_allocate_remote_memory() {
        for n in 0..512 {
            assert!(Image::parse(&vec![0xff; n]).is_err());
        }
        assert!(span(usize::MAX, 1, usize::MAX).is_err());
        assert!(span(4090, 512, 4096).is_err());
    }
    #[test]
    fn static_tls_is_rejected_instead_of_fabricating_an_index() {
        let mut image = Image {
            bytes: vec![0; 4096],
            preferred_base: 0x180000000,
            entry: 0,
            headers: 512,
            sections: vec![],
            directories: [(0, 0); 16],
        };
        image.directories[9] = (512, 40);
        image.patch_u64(512, 0x180001000).unwrap();
        image.patch_u64(520, 0x180001008).unwrap();
        assert!(image
            .tls_callbacks(image.preferred_base)
            .unwrap_err()
            .contains("static TLS"));
    }
}
