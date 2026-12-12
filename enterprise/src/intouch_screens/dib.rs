//! Windows device-independent bitmaps (`BITMAPINFOHEADER` + palette +
//! pixels, uncompressed 1/4/8/16/24/32 bpp) to PNG.

use std::io::Write;

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Largest bitmap side converted (a window is at most 7680 px wide).
const MAX_SIDE: u32 = 8192;

/// RGB pixels of a DIB: (width, height, rows top to bottom). `None` for a
/// compressed or malformed bitmap.
pub fn decode(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if dib.len() < 40 {
        return None;
    }
    let hs = u32_at(dib, 0) as usize;
    if !(40..=124).contains(&hs) || dib.len() < hs {
        return None;
    }
    let w = u32_at(dib, 4) as i32;
    let h = u32_at(dib, 8) as i32;
    let bpp = u16_at(dib, 14) as u32;
    let comp = u32_at(dib, 16);
    if w <= 0 || h == 0 || !matches!(comp, 0 | 3) || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let (w, flip, hh) = (w as u32, h > 0, h.unsigned_abs());
    if w > MAX_SIDE || hh > MAX_SIDE {
        return None;
    }
    let clr_used = u32_at(dib, 32) as usize;
    let ncol = if bpp <= 8 {
        if clr_used > 0 {
            clr_used.min(256)
        } else {
            1 << bpp
        }
    } else {
        0
    };
    // 16 bpp: 5-5-5 unless BI_BITFIELDS gives the masks (after a 40-byte
    // header, or inside a bigger one).
    let masks = if comp == 3 && dib.len() >= 52 {
        [u32_at(dib, 40), u32_at(dib, 44), u32_at(dib, 48)]
    } else {
        [0x7C00, 0x03E0, 0x001F]
    };
    let mut off = hs + if comp == 3 && hs == 40 { 12 } else { 0 };
    let pal_end = off + ncol * 4;
    if dib.len() < pal_end {
        return None;
    }
    let pal: Vec<[u8; 3]> = (0..ncol)
        .map(|i| {
            let p = &dib[off + 4 * i..off + 4 * i + 3];
            [p[2], p[1], p[0]]
        })
        .collect();
    off = pal_end;
    let stride = (w as usize * bpp as usize).div_ceil(32) * 4;
    if dib.len() < off + stride * hh as usize {
        return None;
    }
    let mut out = Vec::with_capacity(w as usize * hh as usize * 3);
    for row in 0..hh as usize {
        let r = if flip { hh as usize - 1 - row } else { row };
        let line = &dib[off + r * stride..off + (r + 1) * stride];
        for x in 0..w as usize {
            let px = match bpp {
                24 | 32 => {
                    let s = bpp as usize / 8;
                    let p = &line[x * s..x * s + 3];
                    [p[2], p[1], p[0]]
                }
                16 => {
                    let v = u16_at(line, x * 2) as u32;
                    let c = |m: u32| {
                        if m == 0 {
                            return 0;
                        }
                        let shift = m.trailing_zeros();
                        let max = m >> shift;
                        (((v & m) >> shift) * 255 / max) as u8
                    };
                    [c(masks[0]), c(masks[1]), c(masks[2])]
                }
                _ => {
                    let per = 8 / bpp as usize;
                    let mask = (1u8 << bpp) - 1;
                    let byte = line[x / per];
                    let idx = (byte >> ((per - 1 - x % per) * bpp as usize)) & mask;
                    pal.get(idx as usize).copied().unwrap_or([0, 0, 0])
                }
            };
            out.extend_from_slice(&px);
        }
    }
    Some((w, hh, out))
}

/// A DIB as PNG bytes.
pub fn to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let (w, h, rgb) = decode(dib)?;
    Some(encode_png(w, h, &rgb))
}

/// RGB rows → PNG (8-bit truecolour, filter 0, zlib).
pub fn encode_png(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(rgb.len() + h as usize);
    for row in rgb.chunks_exact(w as usize * 3) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = z.write_all(&raw);
    let idat = z.finish().unwrap_or_default();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [
        (&b"IHDR"[..], &ihdr[..]),
        (&b"IDAT"[..], &idat[..]),
        (&b"IEND"[..], &[][..]),
    ] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    }
    png
}

fn crc32(b: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &x in b {
        c ^= x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2×2 24-bit bottom-up DIB: bottom row red, blue; top row green, white.
    pub fn dib_2x2() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&24u16.to_le_bytes());
        d.extend_from_slice(&[0; 24]);
        // bottom row (BGR), padded to 8 bytes
        d.extend_from_slice(&[0, 0, 255, 255, 0, 0, 0, 0]);
        d.extend_from_slice(&[0, 255, 0, 255, 255, 255, 0, 0]);
        d
    }

    #[test]
    fn a_bottom_up_dib_decodes_top_row_first() {
        let (w, h, px) = decode(&dib_2x2()).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&px[..6], &[0, 255, 0, 255, 255, 255]);
        assert_eq!(&px[6..], &[255, 0, 0, 0, 0, 255]);
        let png = to_png(&dib_2x2()).unwrap();
        assert!(voltrus::screen_images::sniff(&png).is_some());
    }

    #[test]
    fn a_palette_dib_and_junk() {
        // 1 bpp, 8×1, palette black/white, pixels 10100000
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&8i32.to_le_bytes());
        d.extend_from_slice(&1i32.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&[0; 24]);
        d.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]);
        d.extend_from_slice(&[0b1010_0000, 0, 0, 0]);
        let (_, _, px) = decode(&d).unwrap();
        assert_eq!(&px[..9], &[255, 255, 255, 0, 0, 0, 255, 255, 255]);
        assert!(decode(&d[..50]).is_none());
        assert!(decode(b"not a bitmap").is_none());
    }

    #[test]
    fn a_565_bitfields_dib() {
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&1i32.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&16u16.to_le_bytes());
        d.extend_from_slice(&3u32.to_le_bytes());
        d.extend_from_slice(&[0; 20]);
        for m in [0xF800u32, 0x07E0, 0x001F] {
            d.extend_from_slice(&m.to_le_bytes());
        }
        d.extend_from_slice(&0xF800u16.to_le_bytes());
        d.extend_from_slice(&0x07E0u16.to_le_bytes());
        let (_, _, px) = decode(&d).unwrap();
        assert_eq!(px, vec![255, 0, 0, 0, 255, 0]);
    }
}
