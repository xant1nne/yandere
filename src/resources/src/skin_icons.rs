// Runtime VPK-backed inventory icons with disk cache in `%TEMP%\yandere\assets\icons`.
// Zero icon bytes are embedded in the binary.
use std::fs;
use std::path::PathBuf;

use crate::{vpk, vtex};

fn cache_path(definition: i16, paint: u32) -> Option<PathBuf> {
    let dir = std::env::temp_dir()
        .join("yandere")
        .join("assets")
        .join("icons");
    Some(dir.join(format!("{definition}_{paint}.raw")))
}

fn read_disk_cache(definition: i16, paint: u32) -> Option<(u32, u32, Vec<u8>)> {
    let path = cache_path(definition, paint)?;
    let bytes = yandere_config::storage::read_bounded(&path, 8 + 2048 * 2048 * 4).ok()?;
    if bytes.len() < 8 {
        return None;
    }
    let w = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let h = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if w == 0 || h == 0 || w > 2048 || h > 2048 || bytes.len() != 8 + expected {
        return None;
    }
    Some((w, h, bytes[8..].to_vec()))
}

fn write_disk_cache(definition: i16, paint: u32, w: u32, h: u32, rgba: &[u8]) {
    let Some(path) = cache_path(definition, paint) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut buf = Vec::with_capacity(8 + rgba.len());
    buf.extend_from_slice(&w.to_le_bytes());
    buf.extend_from_slice(&h.to_le_bytes());
    buf.extend_from_slice(rgba);
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, &buf).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

pub fn has_icon(definition: i16, paint: u32) -> bool {
    if cache_path(definition, paint).is_some_and(|p| p.is_file()) {
        return true;
    }
    let (Some(archive), Some(index)) = (vpk::global(), vpk::items_index()) else {
        return false;
    };
    index
        .resolve_icon_vpk_path(archive, definition, paint)
        .is_some()
}

pub fn decode_rgba(definition: i16, paint: u32) -> Option<(u32, u32, Vec<u8>)> {
    if let Some(cached) = read_disk_cache(definition, paint) {
        return Some(cached);
    }
    let archive = vpk::global()?;
    let index = vpk::items_index()?;
    let vpk_path = index.resolve_icon_vpk_path(archive, definition, paint)?;
    let raw_vtex = archive.read(&vpk_path)?;
    let decoded = vtex::decode_vtex_c(&raw_vtex)?;
    write_disk_cache(
        definition,
        paint,
        decoded.width,
        decoded.height,
        &decoded.rgba,
    );
    Some((decoded.width, decoded.height, decoded.rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a local CS2 VPK; run explicitly with --ignored"]
    fn decode_live_vpk_icons_without_embedded_pack() {
        assert!(vpk::global().is_some(), "local CS2 VPK is required");
        for (def, paint) in [(7, 0), (7, 282), (9, 279)] {
            assert!(has_icon(def, paint), "missing VPK icon ({def}, {paint})");
            let (w, h, rgba) = decode_rgba(def, paint).expect("decode VPK icon failed");
            assert!(w >= 128 && h >= 64, "unexpected icon size {w}x{h}");
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            assert!(
                rgba.chunks_exact(4).any(|px| px[3] > 0),
                "icon is completely transparent"
            );
        }
    }

    #[test]
    #[ignore = "requires a local CS2 VPK; run explicitly with --ignored"]
    fn decode_all_glove_family_thumbnails_from_vpk() {
        assert!(vpk::global().is_some(), "local CS2 VPK is required");
        // Broken Fang, Bloodhound, Sport, Driver, Hand Wraps, Moto, Specialist, Hydra.
        for def in [4725i16, 5027, 5030, 5031, 5032, 5033, 5034, 5035] {
            assert!(
                has_icon(def, 0),
                "missing VPK thumbnail for glove def {def}"
            );
            let (w, h, rgba) =
                decode_rgba(def, 0).unwrap_or_else(|| panic!("decode glove def {def} failed"));
            assert!(
                w >= 128 && h >= 64,
                "unexpected glove size {w}x{h} for {def}"
            );
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            assert!(
                rgba.chunks_exact(4).any(|px| px[3] > 0),
                "glove def {def} icon is completely transparent"
            );
        }
    }
}
