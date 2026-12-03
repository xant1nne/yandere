// Config block: offline PE audit; DLLs are read as bytes, never loaded or executed.
use std::{
    fs,
    path::{Path, PathBuf},
};
use yandere_config::{
    offsets::{ENGINE_BUILD_NUMBER, EXPECTED_BUILD_NUMBER},
    signatures::{
        AGGREGATE_GENERATE_PRIMITIVES_RVA, AGGREGATE_GENERATE_PRIMITIVES_SLOT_RVA,
        BASE_SCENE_GENERATE_PRIMITIVES_SLOT_RVA, GENERATE_PRIMITIVES_RVA, SIG_CREATE_MATERIAL,
    },
};
use yandere_world_beta::kv3::{SIG_KV3_CONSTRUCT, SIG_KV3_DESTROY};
const DEFAULT_GAME: &str =
    r"C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game";
const MAX_IMAGE_SIZE: usize = 512 * 1024 * 1024;

fn word<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], String> {
    bytes
        .get(offset..offset.checked_add(N).ok_or("overflow")?)
        .ok_or_else(|| format!("truncated data at {offset:X}"))?
        .try_into()
        .map_err(|_| "invalid word".into())
}
fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(word(bytes, offset)?))
}
fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(word(bytes, offset)?))
}
fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, String> {
    Ok(u64::from_le_bytes(word(bytes, offset)?))
}

struct Image {
    bytes: Vec<u8>,
    preferred_base: u64,
}
impl Image {
    fn open(path: &Path) -> Result<Self, String> {
        let raw = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if raw.get(..2) != Some(b"MZ") {
            return Err("not PE".into());
        }
        let pe = u32_at(&raw, 0x3c)? as usize;
        if word::<4>(&raw, pe)? != *b"PE\0\0" || u16_at(&raw, pe + 4)? != 0x8664 {
            return Err("not AMD64 PE".into());
        }
        let optional = pe + 24;
        if u16_at(&raw, optional)? != 0x20b {
            return Err("not PE32+".into());
        }
        let preferred_base = u64_at(&raw, optional + 24)?;
        let image_size = u32_at(&raw, optional + 56)? as usize;
        if image_size == 0 || image_size > MAX_IMAGE_SIZE {
            return Err("invalid image size".into());
        }
        let mut bytes = vec![0; image_size];
        let sections = u16_at(&raw, pe + 6)? as usize;
        let table = optional + u16_at(&raw, pe + 20)? as usize;
        for index in 0..sections {
            let entry = table + index * 40;
            let rva = u32_at(&raw, entry + 12)? as usize;
            let size = u32_at(&raw, entry + 16)? as usize;
            let source = u32_at(&raw, entry + 20)? as usize;
            if size == 0 {
                continue;
            }
            let data = raw
                .get(source..source.checked_add(size).ok_or("section overflow")?)
                .ok_or("truncated section")?;
            bytes
                .get_mut(rva..rva.checked_add(size).ok_or("section overflow")?)
                .ok_or("section out of bounds")?
                .copy_from_slice(data);
        }
        Ok(Self {
            bytes,
            preferred_base,
        })
    }

    fn unique(&self, text: &str) -> Result<usize, String> {
        let pattern = yandere_core::pattern::Pattern::parse(text).ok_or("bad pattern")?;
        let base = self.bytes.as_ptr() as usize;
        let first = pattern
            .scan(base, self.bytes.len())
            .ok_or("pattern not found")?;
        let remaining = self.bytes.len() - (first - base) - 1;
        if pattern.scan(first + 1, remaining).is_some() {
            return Err("pattern is not unique".into());
        }
        Ok(first - base)
    }
}

fn main() -> Result<(), String> {
    let game = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| DEFAULT_GAME.into());
    let engine = Image::open(&game.join("bin/win64/engine2.dll"))?;
    let build = u32_at(&engine.bytes, ENGINE_BUILD_NUMBER)?;
    if build == 0 || build == u32::MAX {
        println!("engine2 build is initialized at runtime; offline value={build}; update() requires {EXPECTED_BUILD_NUMBER}");
    } else if build != EXPECTED_BUILD_NUMBER {
        return Err(format!("build {build}, expected {EXPECTED_BUILD_NUMBER}"));
    } else {
        println!("engine2 build={build}");
    }
    let scene = Image::open(&game.join("bin/win64/scenesystem.dll"))?;
    for (name, slot, target) in [
        (
            "base",
            BASE_SCENE_GENERATE_PRIMITIVES_SLOT_RVA,
            GENERATE_PRIMITIVES_RVA,
        ),
        (
            "aggregate",
            AGGREGATE_GENERATE_PRIMITIVES_SLOT_RVA,
            AGGREGATE_GENERATE_PRIMITIVES_RVA,
        ),
    ] {
        let actual = u64_at(&scene.bytes, slot)?;
        if actual != scene.preferred_base + target as u64 {
            return Err(format!("{name}: unexpected slot target {actual:X}"));
        }
        println!("{name}: slot RVA {slot:X} -> function RVA {target:X}");
    }
    for (name, path, signature) in [
        (
            "CreateMaterial",
            "bin/win64/materialsystem2.dll",
            SIG_CREATE_MATERIAL,
        ),
        (
            "KeyValues3 constructor",
            "bin/win64/tier0.dll",
            SIG_KV3_CONSTRUCT,
        ),
        (
            "KeyValues3 destructor",
            "bin/win64/tier0.dll",
            SIG_KV3_DESTROY,
        ),
    ] {
        let image = Image::open(&game.join(path))?;
        let rva = image
            .unique(signature)
            .map_err(|error| format!("{name}: {error}"))?;
        println!("{name}: unique RVA {rva:X}");
    }
    Ok(())
}
