// Runtime VPK-backed weapon finish textures parsed directly from CS2's pak01_dir.vpk.
// Zero external .bin packs and zero embedded texture bytes.
use crate::{vpk, vtex};

pub fn has_texture(paint: u32) -> bool {
    if paint == 0 {
        return false;
    }
    let (Some(archive), Some(index)) = (vpk::global(), vpk::items_index()) else {
        return false;
    };
    index.resolve_finish_vtex_path(archive, paint).is_some()
}

pub fn decode_rgba(paint: u32) -> Option<(u32, u32, Vec<u8>)> {
    if paint == 0 {
        return None;
    }
    let archive = vpk::global()?;
    let index = vpk::items_index()?;
    let vtex_path = index.resolve_finish_vtex_path(archive, paint)?;
    let raw_vtex = archive.read(&vtex_path)?;
    let decoded = vtex::decode_vtex_c(&raw_vtex)?;
    Some((decoded.width, decoded.height, decoded.rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a local CS2 VPK; run explicitly with --ignored"]
    fn decode_live_vpk_finish_textures_without_bin_pack() {
        assert!(vpk::global().is_some(), "local CS2 VPK is required");
        for paint in [279u32, 282] {
            assert!(has_texture(paint), "missing VPK finish for paint {paint}");
            let (w, h, rgba) =
                decode_rgba(paint).unwrap_or_else(|| panic!("decode VPK finish {paint} failed"));
            assert!(w >= 64 && h >= 64, "unexpected finish size {w}x{h}");
            assert_eq!(rgba.len(), (w * h * 4) as usize);
        }
    }
}
