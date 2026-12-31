use anyhow::{Context, Result};
use std::path::Path;

/// Returns true if the file extension is a supported image/video format for metadata stripping.
pub fn is_supported_media(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("jpg" | "jpeg" | "png" | "webp" | "mp4" | "mov" | "m4v")
    )
}

/// Writes a metadata-stripped copy of `src` to `dst` without modifying `src`.
/// Returns `Ok(true)` if the file was rewritten (stripped), or `Ok(false)` if unsupported
/// or unrecognized format.
pub fn strip_metadata_if_supported(src: &Path, dst: &Path) -> Result<bool> {
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let Some(ext) = ext else {
        return Ok(false);
    };
    let bytes = std::fs::read(src).with_context(|| format!("read {}", src.display()))?;
    let stripped = match ext.as_str() {
        "jpg" | "jpeg" => strip_jpeg(&bytes),
        "png" => strip_png(&bytes),
        "webp" => strip_webp(&bytes),
        "mp4" | "mov" | "m4v" => strip_mp4(&bytes),
        _ => None,
    };
    let Some(out) = stripped else {
        return Ok(false);
    };
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(dst, out).with_context(|| format!("write {}", dst.display()))?;
    Ok(true)
}

/// Losslessly removes JPEG APP1 (EXIF/XMP), APP13 (IPTC), and COM (comment) segments.
fn strip_jpeg(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[0..2]); // SOI
    let mut i = 2usize;
    let mut changed = false;

    while i + 1 < data.len() {
        if data[i] != 0xFF {
            out.extend_from_slice(&data[i..]);
            break;
        }
        // Skip fill bytes (0xFF).
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;

        // Start of Scan (0xDA) or End of Image (0xD9): copy remainder verbatim.
        if marker == 0xDA || marker == 0xD9 {
            out.push(0xFF);
            out.push(marker);
            out.extend_from_slice(&data[i..]);
            break;
        }
        // Standalone markers without length (RST0..RST7, TEM).
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            out.push(0xFF);
            out.push(marker);
            continue;
        }
        if i + 2 > data.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            return None;
        }
        // Drop APP1 (EXIF/XMP), APP13 (IPTC), and COM (comment).
        if marker == 0xE1 || marker == 0xED || marker == 0xFE {
            changed = true;
        } else {
            out.push(0xFF);
            out.push(marker);
            out.extend_from_slice(&data[i..i + seg_len]);
        }
        i += seg_len;
    }
    changed.then_some(out)
}

/// Losslessly removes PNG `eXIf`, `tEXt`, `iTXt`, `zTXt`, and `tIME` chunks.
fn strip_png(data: &[u8]) -> Option<Vec<u8>> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if data.len() < 8 || &data[..8] != SIG {
        return None;
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(SIG);
    let mut i = 8usize;
    let mut changed = false;

    while i + 12 <= data.len() {
        let len = u32::from_be_bytes(data[i..i + 4].try_into().ok()?) as usize;
        let kind = &data[i + 4..i + 8];
        let total = 12usize.checked_add(len)?;
        if i + total > data.len() {
            return None;
        }
        if matches!(kind, b"eXIf" | b"tEXt" | b"iTXt" | b"zTXt" | b"tIME") {
            changed = true;
        } else {
            out.extend_from_slice(&data[i..i + total]);
        }
        i += total;
        if kind == b"IEND" {
            break;
        }
    }
    changed.then_some(out)
}

/// Losslessly removes WebP `EXIF` and `XMP ` RIFF chunks and clears their VP8X flags.
fn strip_webp(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    let mut body = Vec::with_capacity(data.len() - 12);
    let mut i = 12usize;
    let mut changed = false;

    while i + 8 <= data.len() {
        let fourcc = &data[i..i + 4];
        let len = u32::from_le_bytes(data[i + 4..i + 8].try_into().ok()?) as usize;
        let padded = len + (len & 1);
        let chunk_end = i.checked_add(8)?.checked_add(padded)?;
        if chunk_end > data.len() {
            return None;
        }
        if fourcc == b"EXIF" || fourcc == b"XMP " {
            changed = true;
        } else if fourcc == b"VP8X" && len >= 10 {
            let mut chunk = data[i..chunk_end].to_vec();
            let flags = chunk[8];
            let cleared = flags & !(0x08 | 0x04); // clear EXIF (bit 3) and XMP (bit 2)
            if cleared != flags {
                chunk[8] = cleared;
                changed = true;
            }
            body.extend_from_slice(&chunk);
        } else {
            body.extend_from_slice(&data[i..chunk_end]);
        }
        i = chunk_end;
    }
    if !changed {
        return None;
    }
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(b"RIFF");
    let riff_size = (4 + body.len()) as u32;
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    Some(out)
}

/// Losslessly neutralizes `udta` and `meta` boxes inside ISO BMFF (`moov`) containers
/// by renaming them to `free` and zeroing their payloads so chunk offsets stay intact.
fn strip_mp4(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = data.to_vec();
    let changed = neutralize_moov_boxes(&mut out, 0, data.len(), false);
    changed.then_some(out)
}

fn neutralize_moov_boxes(buf: &mut [u8], start: usize, end: usize, in_moov: bool) -> bool {
    let mut i = start;
    let mut changed = false;
    while i + 8 <= end {
        let size32 = u32::from_be_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]) as u64;
        let kind: [u8; 4] = [buf[i + 4], buf[i + 5], buf[i + 6], buf[i + 7]];
        let (header, box_size) = if size32 == 1 {
            if i + 16 > end {
                break;
            }
            let s64 = u64::from_be_bytes([
                buf[i + 8],
                buf[i + 9],
                buf[i + 10],
                buf[i + 11],
                buf[i + 12],
                buf[i + 13],
                buf[i + 14],
                buf[i + 15],
            ]);
            (16usize, s64)
        } else if size32 == 0 {
            (8usize, (end - i) as u64)
        } else {
            (8usize, size32)
        };
        if box_size < header as u64 || i as u64 + box_size > end as u64 {
            break;
        }
        let box_end = i + box_size as usize;
        if in_moov && (&kind == b"udta" || &kind == b"meta") {
            buf[i + 4..i + 8].copy_from_slice(b"free");
            buf[i + header..box_end].fill(0);
            changed = true;
        } else if &kind == b"moov" {
            if neutralize_moov_boxes(buf, i + header, box_end, true) {
                changed = true;
            }
        }
        i = box_end;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_strips_exif_and_com_preserves_image() {
        let mut jpeg = vec![0xFF, 0xD8]; // SOI
        jpeg.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x06, b'E', b'x', b'i', b'f']); // APP1
        jpeg.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x04, b'h', b'i']); // COM
        jpeg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0x12, 0x34, 0xFF, 0xD9]); // SOS + EOI
        let out = strip_jpeg(&jpeg).expect("expected stripped jpeg");
        assert!(!out.windows(4).any(|w| w == b"Exif"));
        assert!(!out.windows(2).any(|w| w == [0xFF, 0xFE]));
        assert!(out.starts_with(&[0xFF, 0xD8, 0xFF, 0xDA]));
        assert!(out.ends_with(&[0xFF, 0xD9]));
    }

    #[test]
    fn png_strips_exif_and_text_chunks() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let add = |buf: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]| {
            buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            buf.extend_from_slice(kind);
            buf.extend_from_slice(payload);
            buf.extend_from_slice(&[0u8; 4]); // crc placeholder
        };
        add(&mut png, b"IHDR", &[1, 2, 3, 4]);
        add(&mut png, b"eXIf", b"GPSDATA");
        add(&mut png, b"tEXt", b"Author=Bob");
        add(&mut png, b"IEND", &[]);

        let out = strip_png(&png).expect("expected stripped png");
        assert!(out.windows(4).any(|w| w == b"IHDR"));
        assert!(!out.windows(4).any(|w| w == b"eXIf"));
        assert!(!out.windows(4).any(|w| w == b"tEXt"));
        assert!(out.windows(4).any(|w| w == b"IEND"));
    }

    #[test]
    fn mp4_neutralizes_udta_preserving_length() {
        let mut mp4 = Vec::new();
        // udta box: 16 bytes
        let mut udta = Vec::new();
        udta.extend_from_slice(&16u32.to_be_bytes());
        udta.extend_from_slice(b"udta");
        udta.extend_from_slice(b"GPS12345");
        // moov box: 8 + udta.len()
        mp4.extend_from_slice(&((8 + udta.len()) as u32).to_be_bytes());
        mp4.extend_from_slice(b"moov");
        mp4.extend_from_slice(&udta);

        let out = strip_mp4(&mp4).expect("expected stripped mp4");
        assert_eq!(out.len(), mp4.len());
        assert!(!out.windows(4).any(|w| w == b"udta"));
        assert!(out.windows(4).any(|w| w == b"free"));
        assert!(!out.windows(3).any(|w| w == b"GPS"));
    }

    #[test]
    fn webp_strips_exif_and_clears_vp8x_flag() {
        let mut body = Vec::new();
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&10u32.to_le_bytes());
        body.extend_from_slice(&[0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // EXIF+XMP flags
        body.extend_from_slice(b"EXIF");
        body.extend_from_slice(&4u32.to_le_bytes());
        body.extend_from_slice(b"TEST");
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&((4 + body.len()) as u32).to_le_bytes());
        webp.extend_from_slice(b"WEBP");
        webp.extend_from_slice(&body);

        let out = strip_webp(&webp).expect("expected stripped webp");
        assert!(!out.windows(4).any(|w| w == b"EXIF"));
        // VP8X flags byte at offset 12 (RIFF+WEBP) + 8 (chunk hdr) = 20
        assert_eq!(out[20] & 0x0C, 0);
    }
}
