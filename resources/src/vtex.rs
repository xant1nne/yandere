// Pure-Rust Source 2 `.vtex_c` parser + LZ4 block decompressor.
// Supports BGRA8888 (28), RGBA8888 (4), DXT1 (1), DXT5 (2), and embedded PNG (16).

pub struct DecodedTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

const FMT_DXT1: u8 = 1;
const FMT_DXT5: u8 = 2;
const FMT_RGBA8888: u8 = 4;
const FMT_PNG_RGBA8888: u8 = 16;
const FMT_BGRA8888: u8 = 28;
const EXTRA_COMPRESSED_MIP_SIZE: u32 = 4;

pub fn decode_image_limited(
    bytes: &[u8],
    max_side: u32,
    max_bytes: u64,
) -> Option<image::RgbaImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    limits.max_alloc = Some(max_bytes);
    reader.limits(limits);
    Some(reader.decode().ok()?.to_rgba8())
}

pub fn decode_png_limited(bytes: &[u8], max_side: u32, max_bytes: u64) -> Option<image::RgbaImage> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    limits.max_alloc = Some(max_bytes);
    reader.limits(limits);
    Some(reader.decode().ok()?.to_rgba8())
}

pub fn decode_vtex_c(data: &[u8]) -> Option<DecodedTexture> {
    if data.len() < 16 {
        return None;
    }
    let block_offset = 8usize.checked_add(u32_le(data, 8)? as usize)?;
    let block_count = u32_le(data, 12)? as usize;
    if block_count == 0 || block_count > 64 {
        return None;
    }

    let mut data_start = 0usize;
    let mut data_size = 0usize;
    for i in 0..block_count {
        let off = block_offset.checked_add(i * 12)?;
        if off + 12 > data.len() {
            return None;
        }
        if &data[off..off + 4] == b"DATA" {
            data_start = off
                .checked_add(4)?
                .checked_add(u32_le(data, off + 4)? as usize)?;
            data_size = u32_le(data, off + 8)? as usize;
            break;
        }
    }
    if data_start == 0 || data_start + 40 > data.len() {
        return None;
    }

    let width = u16_le(data, data_start + 20)? as u32;
    let height = u16_le(data, data_start + 22)? as u32;
    let format = *data.get(data_start + 26)?;
    let num_mips = *data.get(data_start + 27)?;
    if width == 0 || height == 0 || width > 4096 || height > 4096 || num_mips == 0 {
        return None;
    }

    // Check extra data for LZ4 compressed mip sizes (etype == 4).
    let extra_rel = u32_le(data, data_start + 32)? as usize;
    let extra_count = u32_le(data, data_start + 36)? as usize;
    let extra_off = data_start + 32 + extra_rel;

    let mut lz4_compressed = false;
    let mut mip0_compressed_size: Option<usize> = None;

    if extra_count <= 32 {
        for i in 0..extra_count {
            let eo = extra_off.checked_add(i * 12)?;
            if eo + 12 > data.len() {
                break;
            }
            let etype = u32_le(data, eo)?;
            let edata_off = eo + 4 + u32_le(data, eo + 4)? as usize;
            let edata_size = u32_le(data, eo + 8)? as usize;
            if etype == EXTRA_COMPRESSED_MIP_SIZE
                && edata_size >= 12
                && edata_off + 12 <= data.len()
            {
                let flag = u32_le(data, edata_off)?;
                let rel = u32_le(data, edata_off + 4)? as usize;
                let count = u32_le(data, edata_off + 8)? as usize;
                if flag != 0 && count > 0 {
                    let sizes_off = edata_off + 4 + rel;
                    if sizes_off + 4 <= data.len() {
                        lz4_compressed = true;
                        mip0_compressed_size = Some(u32_le(data, sizes_off)? as usize);
                    }
                }
            }
        }
    }

    let payload_start = data_start.checked_add(data_size)?;
    if payload_start >= data.len() {
        return None;
    }

    if format == FMT_PNG_RGBA8888 {
        let png_slice = &data[payload_start..];
        let img = decode_png_limited(png_slice, 4096, 64 * 1024 * 1024)?;
        let (w, h) = img.dimensions();
        return Some(DecodedTexture {
            width: w,
            height: h,
            rgba: img.into_raw(),
        });
    }

    let expected_raw = raw_mip_size(format, width, height)?;
    let mip0_bytes: Vec<u8> = if lz4_compressed {
        let comp_len = mip0_compressed_size?;
        if comp_len == 0 || comp_len > data.len() - payload_start {
            return None;
        }
        // Source 2 stores mips smallest-to-largest; mip 0 is at the end of the file.
        let comp_start = data.len() - comp_len;
        if comp_len == expected_raw {
            data[comp_start..].to_vec()
        } else {
            lz4_decompress_block(&data[comp_start..], expected_raw)?
        }
    } else {
        if expected_raw > data.len() - payload_start {
            return None;
        }
        let raw_start = data.len() - expected_raw;
        data[raw_start..].to_vec()
    };

    let rgba = match format {
        FMT_RGBA8888 => mip0_bytes,
        FMT_BGRA8888 => {
            let mut out = mip0_bytes;
            for px in out.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            out
        }
        FMT_DXT1 => decode_dxt1(&mip0_bytes, width, height),
        FMT_DXT5 => decode_dxt5(&mip0_bytes, width, height),
        _ => return None,
    };

    Some(DecodedTexture {
        width,
        height,
        rgba,
    })
}

fn raw_mip_size(format: u8, w: u32, h: u32) -> Option<usize> {
    let bw = ((w + 3) / 4) as usize;
    let bh = ((h + 3) / 4) as usize;
    match format {
        FMT_RGBA8888 | FMT_BGRA8888 => (w as usize).checked_mul(h as usize)?.checked_mul(4),
        FMT_DXT1 => bw.checked_mul(bh)?.checked_mul(8),
        FMT_DXT5 => bw.checked_mul(bh)?.checked_mul(16),
        _ => None,
    }
}

fn lz4_decompress_block(src: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    let mut dst = Vec::with_capacity(expected_len);
    let mut i = 0usize;
    while i < src.len() {
        let token = src[i] as usize;
        i += 1;
        let mut lit_len = token >> 4;
        if lit_len == 15 {
            loop {
                let b = *src.get(i)? as usize;
                i += 1;
                lit_len += b;
                if b != 255 {
                    break;
                }
            }
        }
        if lit_len > expected_len.checked_sub(dst.len())? || i.checked_add(lit_len)? > src.len() {
            return None;
        }
        dst.extend_from_slice(&src[i..i + lit_len]);
        i += lit_len;
        if i >= src.len() {
            break;
        }
        let offset = u16_le(src, i)? as usize;
        i += 2;
        if offset == 0 || offset > dst.len() {
            return None;
        }
        let mut match_len = (token & 0x0F) + 4;
        if (token & 0x0F) == 15 {
            loop {
                let b = *src.get(i)? as usize;
                i += 1;
                match_len += b;
                if b != 255 {
                    break;
                }
            }
        }
        if match_len > expected_len.checked_sub(dst.len())? {
            return None;
        }
        for _ in 0..match_len {
            let b = dst[dst.len() - offset];
            dst.push(b);
        }
    }
    if dst.len() == expected_len {
        Some(dst)
    } else {
        None
    }
}

#[cfg(test)]
mod decompression_limits_tests {
    use super::*;
    #[test]
    fn literals_and_matches_respect_output_budget() {
        assert_eq!(
            lz4_decompress_block(&[0x30, 1, 2, 3], 3),
            Some(vec![1, 2, 3])
        );
        assert!(lz4_decompress_block(&[0x30, 1, 2, 3], 2).is_none());
        assert!(lz4_decompress_block(&[0x10, 7, 1, 0], 4).is_none());
        assert_eq!(lz4_decompress_block(&[0x10, 7, 1, 0], 5), Some(vec![7; 5]));
    }
}

fn unpack_rgb565(c: u16) -> [u8; 3] {
    let r = (((c >> 11) & 31) as u32 * 255 + 15) / 31;
    let g = (((c >> 5) & 63) as u32 * 255 + 31) / 63;
    let b = ((c & 31) as u32 * 255 + 15) / 31;
    [r as u8, g as u8, b as u8]
}

fn decode_dxt1(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    let bw = ((w + 3) / 4) as usize;
    let bh = ((h + 3) / 4) as usize;
    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * 8;
            if off + 8 > src.len() {
                break;
            }
            let c0 = u16::from_le_bytes([src[off], src[off + 1]]);
            let c1 = u16::from_le_bytes([src[off + 2], src[off + 3]]);
            let bits = u32::from_le_bytes([src[off + 4], src[off + 5], src[off + 6], src[off + 7]]);
            let p0 = unpack_rgb565(c0);
            let p1 = unpack_rgb565(c1);
            let mut pal = [[0u8; 4]; 4];
            pal[0] = [p0[0], p0[1], p0[2], 255];
            pal[1] = [p1[0], p1[1], p1[2], 255];
            if c0 > c1 {
                pal[2] = [
                    ((2 * p0[0] as u16 + p1[0] as u16) / 3) as u8,
                    ((2 * p0[1] as u16 + p1[1] as u16) / 3) as u8,
                    ((2 * p0[2] as u16 + p1[2] as u16) / 3) as u8,
                    255,
                ];
                pal[3] = [
                    ((p0[0] as u16 + 2 * p1[0] as u16) / 3) as u8,
                    ((p0[1] as u16 + 2 * p1[1] as u16) / 3) as u8,
                    ((p0[2] as u16 + 2 * p1[2] as u16) / 3) as u8,
                    255,
                ];
            } else {
                pal[2] = [
                    ((p0[0] as u16 + p1[0] as u16) / 2) as u8,
                    ((p0[1] as u16 + p1[1] as u16) / 2) as u8,
                    ((p0[2] as u16 + p1[2] as u16) / 2) as u8,
                    255,
                ];
                pal[3] = [0, 0, 0, 0];
            }
            for py in 0..4 {
                let y = by * 4 + py;
                if y >= h as usize {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= w as usize {
                        continue;
                    }
                    let code = ((bits >> (2 * (py * 4 + px))) & 3) as usize;
                    let dst = (y * w as usize + x) * 4;
                    out[dst..dst + 4].copy_from_slice(&pal[code]);
                }
            }
        }
    }
    out
}

fn decode_dxt5(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    let bw = ((w + 3) / 4) as usize;
    let bh = ((h + 3) / 4) as usize;
    for by in 0..bh {
        for bx in 0..bw {
            let off = (by * bw + bx) * 16;
            if off + 16 > src.len() {
                break;
            }
            let a0 = src[off] as u16;
            let a1 = src[off + 1] as u16;
            let mut apal = [0u8; 8];
            apal[0] = a0 as u8;
            apal[1] = a1 as u8;
            if a0 > a1 {
                for k in 0..6 {
                    apal[2 + k] = (((6 - k as u16) * a0 + (1 + k as u16) * a1) / 7) as u8;
                }
            } else {
                for k in 0..4 {
                    apal[2 + k] = (((4 - k as u16) * a0 + (1 + k as u16) * a1) / 5) as u8;
                }
                apal[6] = 0;
                apal[7] = 255;
            }
            let mut abits = 0u64;
            for k in 0..6 {
                abits |= (src[off + 2 + k] as u64) << (8 * k);
            }
            let c0 = u16::from_le_bytes([src[off + 8], src[off + 9]]);
            let c1 = u16::from_le_bytes([src[off + 10], src[off + 11]]);
            let bits =
                u32::from_le_bytes([src[off + 12], src[off + 13], src[off + 14], src[off + 15]]);
            let p0 = unpack_rgb565(c0);
            let p1 = unpack_rgb565(c1);
            let pal = [
                p0,
                p1,
                [
                    ((2 * p0[0] as u16 + p1[0] as u16) / 3) as u8,
                    ((2 * p0[1] as u16 + p1[1] as u16) / 3) as u8,
                    ((2 * p0[2] as u16 + p1[2] as u16) / 3) as u8,
                ],
                [
                    ((p0[0] as u16 + 2 * p1[0] as u16) / 3) as u8,
                    ((p0[1] as u16 + 2 * p1[1] as u16) / 3) as u8,
                    ((p0[2] as u16 + 2 * p1[2] as u16) / 3) as u8,
                ],
            ];
            for py in 0..4 {
                let y = by * 4 + py;
                if y >= h as usize {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= w as usize {
                        continue;
                    }
                    let idx = py * 4 + px;
                    let code = ((bits >> (2 * idx)) & 3) as usize;
                    let acode = ((abits >> (3 * idx)) & 7) as usize;
                    let dst = (y * w as usize + x) * 4;
                    out[dst] = pal[code][0];
                    out[dst + 1] = pal[code][1];
                    out[dst + 2] = pal[code][2];
                    out[dst + 3] = apal[acode];
                }
            }
        }
    }
    out
}

fn u16_le(data: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?))
}

fn u32_le(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}
