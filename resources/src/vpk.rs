// Pure-Rust Source 2 VPK v1/v2 reader with automatic CS2 discovery and
// `scripts/items/items_game.txt` icon path resolution.
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_ENTRY_BYTES: usize = 64 * 1024 * 1024;
const MAX_KV_DEPTH: usize = 32;
const VPK_SIGNATURE: u32 = 0x55AA_1234;

#[derive(Clone)]
struct VpkEntry {
    archive_index: u16,
    entry_offset: u32,
    entry_length: u32,
    preload: Vec<u8>,
}

pub struct VpkArchive {
    dir_path: PathBuf,
    data_offset: u64,
    entries: HashMap<String, VpkEntry>,
}

impl VpkArchive {
    pub fn open(dir_path: impl AsRef<Path>) -> Option<Self> {
        let dir_path = dir_path.as_ref().to_path_buf();
        let mut file = File::open(&dir_path).ok()?;
        let mut header = [0u8; 28];
        file.read_exact(&mut header[..12]).ok()?;
        let sig = u32::from_le_bytes(header[0..4].try_into().ok()?);
        let version = u32::from_le_bytes(header[4..8].try_into().ok()?);
        let tree_size = u32::from_le_bytes(header[8..12].try_into().ok()?) as usize;
        if sig != VPK_SIGNATURE
            || (version != 1 && version != 2)
            || tree_size == 0
            || tree_size > 256 * 1024 * 1024
        {
            return None;
        }
        let header_size: u64 = if version == 2 {
            file.read_exact(&mut header[12..28]).ok()?;
            28
        } else {
            12
        };

        let mut tree = vec![0u8; tree_size];
        file.read_exact(&mut tree).ok()?;

        let mut entries = HashMap::new();
        let mut cursor = 0usize;
        let read_cstr = |buf: &[u8], pos: &mut usize| -> Option<String> {
            let start = *pos;
            let rel = buf[start..].iter().position(|&b| b == 0)?;
            *pos = start + rel + 1;
            Some(String::from_utf8_lossy(&buf[start..start + rel]).into_owned())
        };

        loop {
            let ext = read_cstr(&tree, &mut cursor)?;
            if ext.is_empty() {
                break;
            }
            loop {
                let dir = read_cstr(&tree, &mut cursor)?;
                if dir.is_empty() {
                    break;
                }
                loop {
                    let name = read_cstr(&tree, &mut cursor)?;
                    if name.is_empty() {
                        break;
                    }
                    if cursor + 18 > tree.len() {
                        return None;
                    }
                    let preload_bytes =
                        u16::from_le_bytes(tree[cursor + 4..cursor + 6].try_into().ok()?) as usize;
                    let archive_index =
                        u16::from_le_bytes(tree[cursor + 6..cursor + 8].try_into().ok()?);
                    let entry_offset =
                        u32::from_le_bytes(tree[cursor + 8..cursor + 12].try_into().ok()?);
                    let entry_length =
                        u32::from_le_bytes(tree[cursor + 12..cursor + 16].try_into().ok()?);
                    let terminator =
                        u16::from_le_bytes(tree[cursor + 16..cursor + 18].try_into().ok()?);
                    if terminator != 0xFFFF {
                        return None;
                    }
                    cursor += 18;
                    if cursor + preload_bytes > tree.len() {
                        return None;
                    }
                    let preload = tree[cursor..cursor + preload_bytes].to_vec();
                    cursor += preload_bytes;

                    let full = if dir == " " {
                        format!("{name}.{ext}")
                    } else {
                        format!("{dir}/{name}.{ext}")
                    };
                    entries.insert(
                        normalize_path(&full),
                        VpkEntry {
                            archive_index,
                            entry_offset,
                            entry_length,
                            preload,
                        },
                    );
                }
            }
        }

        Some(Self {
            dir_path,
            data_offset: header_size + tree_size as u64,
            entries,
        })
    }

    pub fn contains(&self, path: &str) -> bool {
        self.entries.contains_key(&normalize_path(path))
    }

    pub fn find_first_with_prefix_and_suffix(&self, prefix: &str, suffix: &str) -> Option<String> {
        let norm_prefix = normalize_path(prefix);
        let norm_suffix = normalize_path(suffix);
        self.entries
            .keys()
            .filter(|k| k.starts_with(&norm_prefix) && k.ends_with(&norm_suffix))
            .min()
            .cloned()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn paths_containing(&self, needle: &str) -> Vec<&str> {
        let needle = needle.to_ascii_lowercase();
        let mut paths: Vec<_> = self
            .entries
            .keys()
            .filter(|path| path.contains(&needle))
            .map(String::as_str)
            .collect();
        paths.sort_unstable();
        paths
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        let entry = self.entries.get(&normalize_path(path))?;
        let total = entry
            .preload
            .len()
            .checked_add(entry.entry_length as usize)?;
        if total > MAX_ENTRY_BYTES {
            return None;
        }
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&entry.preload);
        if entry.entry_length == 0 {
            return Some(out);
        }
        let (archive_path, start) = if entry.archive_index == 0x7FFF {
            (
                self.dir_path.clone(),
                self.data_offset + entry.entry_offset as u64,
            )
        } else {
            let dir_name = self.dir_path.file_name()?.to_string_lossy();
            let suffix = format!("_{:03}.vpk", entry.archive_index);
            let replaced = if let Some(prefix) = dir_name.strip_suffix("_dir.vpk") {
                format!("{prefix}{suffix}")
            } else if let Some(prefix) = dir_name.strip_suffix("_DIR.VPK") {
                format!("{prefix}{suffix}")
            } else {
                return None;
            };
            (
                self.dir_path.with_file_name(replaced),
                entry.entry_offset as u64,
            )
        };
        let mut file = File::open(archive_path).ok()?;
        if start.checked_add(entry.entry_length as u64)? > file.metadata().ok()?.len() {
            return None;
        }
        file.seek(SeekFrom::Start(start)).ok()?;
        let pre_len = out.len();
        out.resize(pre_len + entry.entry_length as usize, 0);
        file.read_exact(&mut out[pre_len..]).ok()?;
        Some(out)
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

pub fn discover_cs2_vpk() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("YANDERE_CS2_VPK") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..6 {
            let Some(dir) = cur else { break };
            let candidate = dir.join("game").join("csgo").join("pak01_dir.vpk");
            if candidate.is_file() {
                return Some(candidate);
            }
            let direct = dir.join("csgo").join("pak01_dir.vpk");
            if direct.is_file() {
                return Some(direct);
            }
            cur = dir.parent();
        }
    }
    let defaults = [
        r"C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game\csgo\pak01_dir.vpk",
        r"C:\Program Files\Steam\steamapps\common\Counter-Strike Global Offensive\game\csgo\pak01_dir.vpk",
        r"D:\SteamLibrary\steamapps\common\Counter-Strike Global Offensive\game\csgo\pak01_dir.vpk",
        r"E:\SteamLibrary\steamapps\common\Counter-Strike Global Offensive\game\csgo\pak01_dir.vpk",
    ];
    for candidate in defaults {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn global() -> Option<&'static VpkArchive> {
    static ARCHIVE: OnceLock<Option<VpkArchive>> = OnceLock::new();
    ARCHIVE
        .get_or_init(|| discover_cs2_vpk().and_then(VpkArchive::open))
        .as_ref()
}

/// Lightweight KeyValues index built from `scripts/items/items_game.txt` inside VPK.
pub struct ItemsGameIndex {
    items: HashMap<i16, ItemMeta>,
    paint_kits: HashMap<u32, String>,
}

#[derive(Clone, Default)]
struct ItemMeta {
    name: String,
    image_inventory: Option<String>,
}

impl ItemsGameIndex {
    pub fn from_vpk(vpk: &VpkArchive) -> Option<Self> {
        let bytes = vpk.read("scripts/items/items_game.txt")?;
        let text = String::from_utf8_lossy(&bytes);
        let root = parse_kv(text.trim_start_matches('\u{feff}'))?;
        let items_game = root.get_obj("items_game")?;
        let prefabs_list: Vec<&KvObj> = items_game.all_objs("prefabs");

        let mut items = HashMap::new();
        for raw_items in items_game.all_objs("items") {
            for (k, v) in &raw_items.children {
                let Ok(def) = k.parse::<i16>() else { continue };
                let KvValue::Obj(obj) = v else { continue };
                let mut name = obj.get_str("name").map(str::to_string);
                let mut image = obj.get_str("image_inventory").map(str::to_string);
                if (name.is_none() || image.is_none()) && !prefabs_list.is_empty() {
                    if let Some(prefab_str) = obj.get_str("prefab") {
                        resolve_prefabs(&prefabs_list, prefab_str, 0, &mut name, &mut image);
                    }
                }
                if let Some(name) = name {
                    items.insert(
                        def,
                        ItemMeta {
                            name,
                            image_inventory: image,
                        },
                    );
                }
            }
        }

        let mut paint_kits = HashMap::new();
        for raw_kits in items_game.all_objs("paint_kits") {
            for (k, v) in &raw_kits.children {
                let Ok(id) = k.parse::<u32>() else { continue };
                let KvValue::Obj(obj) = v else { continue };
                if let Some(name) = obj.get_str("name") {
                    paint_kits.insert(id, name.to_string());
                }
            }
        }

        Some(Self { items, paint_kits })
    }

    pub fn paint_kit_name(&self, paint: u32) -> Option<&str> {
        self.paint_kits.get(&paint).map(String::as_str)
    }

    /// Resolves the primary finish `.vtex_c` path for a paint kit directly from
    /// its compiled `.vmat_c` or `.vcompmat_c` in the live CS2 VPK archive.
    pub fn resolve_finish_vtex_path(&self, archive: &VpkArchive, paint: u32) -> Option<String> {
        let kit = self.paint_kits.get(&paint)?;
        let vmat_path = format!("materials/models/weapons/customization/paints/vmats/{kit}.vmat_c");
        if let Some(bytes) = archive.read(&vmat_path) {
            if let Some(found) = extract_finish_vtex_from_resource(
                &bytes,
                b"materials/models/weapons/customization/paints/",
            )
            .into_iter()
            .map(|p| format!("{p}_c"))
            .find(|p| archive.contains(p))
            {
                return Some(found);
            }
        }
        let vcomp_suffix = format!("/{kit}.vcompmat_c");
        if let Some(vcomp_path) =
            archive.find_first_with_prefix_and_suffix("weapons/paints/", &vcomp_suffix)
        {
            if let Some(bytes) = archive.read(&vcomp_path) {
                let mut candidates =
                    extract_finish_vtex_from_resource(&bytes, b"items/assets/paintkits/");
                candidates.sort_by_key(|p| !p.contains("_color_"));
                if let Some(found) = candidates
                    .into_iter()
                    .map(|p| format!("{p}_c"))
                    .find(|p| archive.contains(p))
                {
                    return Some(found);
                }
            }
        }
        None
    }

    pub fn icon_vpk_path(&self, definition: i16, paint: u32) -> Option<String> {
        let item = self.items.get(&definition)?;
        if paint == 0 {
            if let Some(ref image) = item.image_inventory {
                Some(format!("panorama/images/{image}_png.vtex_c"))
            } else {
                Some(format!(
                    "panorama/images/econ/weapons/base_weapons/{}_png.vtex_c",
                    item.name
                ))
            }
        } else {
            let kit = self.paint_kits.get(&paint)?;
            Some(format!(
                "panorama/images/econ/default_generated/{}_{}_light_png.vtex_c",
                item.name, kit
            ))
        }
    }

    /// Resolves an icon path against a live VPK archive. When `paint == 0` and
    /// no base icon exists (e.g. glove families that only ship painted variants
    /// in `default_generated`), falls back to the first matching generated icon.
    pub fn resolve_icon_vpk_path(
        &self,
        archive: &VpkArchive,
        definition: i16,
        paint: u32,
    ) -> Option<String> {
        if let Some(path) = self.icon_vpk_path(definition, paint) {
            if archive.contains(&path) {
                return Some(path);
            }
        }
        if paint == 0 {
            let item = self.items.get(&definition)?;
            let prefix = format!("panorama/images/econ/default_generated/{}_", item.name);
            return archive.find_first_with_prefix_and_suffix(&prefix, "_light_png.vtex_c");
        }
        None
    }
}

fn extract_finish_vtex_from_resource(bytes: &[u8], prefix: &[u8]) -> Vec<String> {
    const SUFFIX: &str = ".vtex";
    let mut out = Vec::new();
    let mut i = 0;
    while i + prefix.len() < bytes.len() {
        if &bytes[i..i + prefix.len()] == prefix {
            let mut end = i + prefix.len();
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric()
                    || matches!(bytes[end], b'/' | b'_' | b'-' | b'.'))
            {
                end += 1;
            }
            if let Ok(s) = std::str::from_utf8(&bytes[i..end]) {
                let lower = s.to_ascii_lowercase();
                if lower.ends_with(SUFFIX)
                    && !lower.contains("/shared/")
                    && !lower.contains("_normal_")
                    && !lower.contains("_rough_")
                    && !lower.contains("_metal_")
                    && !lower.contains("_ambient_occlusion_")
                    && !lower.contains("_ao_")
                    && !lower.contains("_mask_")
                    && !out.contains(&lower)
                {
                    out.push(lower);
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

pub fn items_index() -> Option<&'static ItemsGameIndex> {
    static INDEX: OnceLock<Option<ItemsGameIndex>> = OnceLock::new();
    INDEX
        .get_or_init(|| global().and_then(ItemsGameIndex::from_vpk))
        .as_ref()
}

fn resolve_prefabs(
    prefabs_list: &[&KvObj],
    prefab_list: &str,
    depth: usize,
    name: &mut Option<String>,
    image: &mut Option<String>,
) {
    if depth > 16 {
        return;
    }
    for parent in prefab_list.split_whitespace() {
        let Some(pobj) = prefabs_list.iter().rev().find_map(|p| p.get_obj(parent)) else {
            continue;
        };
        if name.is_none() {
            *name = pobj.get_str("name").map(str::to_string);
        }
        if image.is_none() {
            *image = pobj.get_str("image_inventory").map(str::to_string);
        }
        if let Some(grand) = pobj.get_str("prefab") {
            resolve_prefabs(prefabs_list, grand, depth + 1, name, image);
        }
    }
}

struct KvObj {
    children: Vec<(String, KvValue)>,
}

enum KvValue {
    Str(String),
    Obj(KvObj),
}

impl KvObj {
    fn get_str(&self, key: &str) -> Option<&str> {
        self.children.iter().rev().find_map(|(k, v)| {
            if k.eq_ignore_ascii_case(key) {
                if let KvValue::Str(s) = v {
                    Some(s.as_str())
                } else {
                    None
                }
            } else {
                None
            }
        })
    }

    fn get_obj(&self, key: &str) -> Option<&KvObj> {
        self.children.iter().rev().find_map(|(k, v)| {
            if k.eq_ignore_ascii_case(key) {
                if let KvValue::Obj(o) = v {
                    Some(o)
                } else {
                    None
                }
            } else {
                None
            }
        })
    }

    fn all_objs(&self, key: &str) -> Vec<&KvObj> {
        self.children
            .iter()
            .filter_map(|(k, v)| {
                if k.eq_ignore_ascii_case(key) {
                    if let KvValue::Obj(o) = v {
                        Some(o)
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect()
    }
}

fn parse_kv(text: &str) -> Option<KvObj> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let next_tok = |pos: &mut usize| -> Option<String> {
        while *pos < bytes.len() {
            let b = bytes[*pos];
            if b.is_ascii_whitespace() {
                *pos += 1;
                continue;
            }
            if b == b'/' && *pos + 1 < bytes.len() && bytes[*pos + 1] == b'/' {
                while *pos < bytes.len() && bytes[*pos] != b'\n' {
                    *pos += 1;
                }
                continue;
            }
            if b == b'{' || b == b'}' {
                *pos += 1;
                return Some((b as char).to_string());
            }
            if b == b'"' {
                *pos += 1;
                let mut s = String::new();
                while *pos < bytes.len() {
                    let ch = bytes[*pos];
                    *pos += 1;
                    if ch == b'\\' && *pos < bytes.len() {
                        s.push(bytes[*pos] as char);
                        *pos += 1;
                    } else if ch == b'"' {
                        break;
                    } else {
                        s.push(ch as char);
                    }
                }
                return Some(s);
            }
            let start = *pos;
            while *pos < bytes.len()
                && !bytes[*pos].is_ascii_whitespace()
                && bytes[*pos] != b'{'
                && bytes[*pos] != b'}'
            {
                *pos += 1;
            }
            return Some(String::from_utf8_lossy(&bytes[start..*pos]).into_owned());
        }
        None
    };

    fn parse_obj(
        pos: &mut usize,
        nested: bool,
        depth: usize,
        next_tok: &dyn Fn(&mut usize) -> Option<String>,
    ) -> Option<KvObj> {
        if depth > MAX_KV_DEPTH {
            return None;
        }
        let mut children = Vec::new();
        while let Some(key) = next_tok(pos) {
            if key == "}" {
                return if nested {
                    Some(KvObj { children })
                } else {
                    None
                };
            }
            if key == "{" {
                return None;
            }
            let val = next_tok(pos)?;
            if val == "{" {
                let sub = parse_obj(pos, true, depth + 1, next_tok)?;
                children.push((key, KvValue::Obj(sub)));
            } else {
                children.push((key, KvValue::Str(val)));
            }
        }
        if nested {
            None
        } else {
            Some(KvObj { children })
        }
    }

    parse_obj(&mut i, false, 0, &next_tok)
}
