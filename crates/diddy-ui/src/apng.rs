//! Animated PNGs (APNG). GPUI decodes every PNG as a single picture, so an
//! animated one, like the nameplates the previous client imports from a ZIP,
//! would stand still. This splits one into its frames for a `RenderImage`,
//! which GPUI then plays like a GIF.

use std::io::Cursor;

use image::codecs::png::PngDecoder;
use image::{AnimationDecoder as _, Frame};

/// The most memory the frames of one animated picture may take once decoded
/// (4 bytes a pixel); a bigger one is shown still.
pub const MAX_FRAME_BYTES: usize = 96 * 1024 * 1024;

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Whether `bytes` are an animated PNG: a PNG with an `acTL` chunk before
/// its first `IDAT`, as the APNG specification places it.
pub fn is_apng(bytes: &[u8]) -> bool {
    let Some(mut rest) = bytes.strip_prefix(SIGNATURE) else {
        return false;
    };
    while rest.len() >= 8 {
        let length = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        match &rest[4..8] {
            b"acTL" => return true,
            b"IDAT" | b"IEND" => return false,
            _ => {}
        }
        // Length, type, data and CRC.
        match length.checked_add(12).and_then(|skip| rest.get(skip..)) {
            Some(next) => rest = next,
            None => return false,
        }
    }
    false
}

/// The frames of an animated PNG in GPUI's BGRA order, or `None` when
/// `bytes` are not one, cannot be decoded, have a single frame, or their
/// frames together would take more than `max_bytes`. That is measured from
/// the headers before anything is decoded.
pub fn frames(bytes: &[u8], max_bytes: usize) -> Option<Vec<Frame>> {
    if !is_apng(bytes) || !fits(bytes, max_bytes) {
        return None;
    }
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), diddy_core::image_limits::limits())
        .ok()?
        .apng()
        .ok()?;
    let mut frames = Vec::new();
    let mut total = 0usize;
    for frame in decoder.into_frames() {
        let mut frame = frame.ok()?;
        total = total.saturating_add(frame.buffer().as_raw().len());
        if total > max_bytes {
            return None;
        }
        // GPUI paints BGRA.
        for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        frames.push(frame);
    }
    (frames.len() > 1).then_some(frames)
}

/// Whether all frames of the picture in `bytes`, at canvas size, take at
/// most `max_bytes`, read from its headers.
pub(crate) fn fits(bytes: &[u8], max_bytes: usize) -> bool {
    let budget = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    diddy_core::image_limits::fits(bytes, budget)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    /// A zlib stream holding `raw` in one stored (uncompressed) block.
    fn zlib(raw: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01, 0x01];
        let length = u16::try_from(raw.len()).unwrap();
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&(!length).to_le_bytes());
        out.extend_from_slice(raw);
        let (mut a, mut b) = (1_u32, 0_u32);
        for &byte in raw {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        out.extend_from_slice(&((b << 16) | a).to_be_bytes());
        out
    }

    /// A 1×1 RGBA PNG of the first colour, or with `animated` an APNG with
    /// one 100 ms frame per colour.
    fn png(colours: &[[u8; 4]], animated: bool) -> Vec<u8> {
        let mut out = SIGNATURE.to_vec();
        let mut header = Vec::new();
        header.extend_from_slice(&1_u32.to_be_bytes());
        header.extend_from_slice(&1_u32.to_be_bytes());
        // 8 bits, RGBA, deflate, adaptive filtering, not interlaced.
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &header);
        if animated {
            let mut control = u32::try_from(colours.len()).unwrap().to_be_bytes().to_vec();
            // Loops forever.
            control.extend_from_slice(&0_u32.to_be_bytes());
            chunk(&mut out, b"acTL", &control);
        }
        let mut sequence = 0_u32;
        for (ix, colour) in colours.iter().enumerate() {
            let mut row = vec![0_u8];
            row.extend_from_slice(colour);
            let data = zlib(&row);
            if animated {
                let mut control = sequence.to_be_bytes().to_vec();
                sequence += 1;
                // Width, height, x and y offset.
                for value in [1_u32, 1, 0, 0] {
                    control.extend_from_slice(&value.to_be_bytes());
                }
                // 1/10 s, no disposal, drawn over nothing.
                control.extend_from_slice(&1_u16.to_be_bytes());
                control.extend_from_slice(&10_u16.to_be_bytes());
                control.extend_from_slice(&[0, 0]);
                chunk(&mut out, b"fcTL", &control);
            }
            if ix == 0 {
                chunk(&mut out, b"IDAT", &data);
            } else {
                let mut frame = sequence.to_be_bytes().to_vec();
                sequence += 1;
                frame.extend_from_slice(&data);
                chunk(&mut out, b"fdAT", &frame);
            }
            if !animated {
                break;
            }
        }
        chunk(&mut out, b"IEND", &[]);
        out
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];

    #[test]
    fn an_apng_is_told_apart_from_a_still_png() {
        assert!(is_apng(&png(&[RED, GREEN], true)));
        assert!(!is_apng(&png(&[RED], false)));
        assert!(!is_apng(b"GIF89a"));
        assert!(!is_apng(b""));
        // Cut off inside the header: not an APNG, and no panic.
        let animated = png(&[RED, GREEN], true);
        assert!(!is_apng(&animated[..20]));
    }

    #[test]
    fn every_frame_of_an_apng_is_decoded_in_bgra() {
        let frames = frames(&png(&[RED, GREEN], true), MAX_FRAME_BYTES).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].buffer().as_raw(), &vec![0, 0, 255, 255]);
        assert_eq!(frames[1].buffer().as_raw(), &vec![0, 255, 0, 255]);
        let (numerator, denominator) = frames[0].delay().numer_denom_ms();
        assert_eq!(numerator / denominator, 100);
    }

    #[test]
    fn still_broken_or_too_big_pictures_have_no_frames() {
        assert!(frames(&png(&[RED], false), MAX_FRAME_BYTES).is_none());
        assert!(frames(b"\x89PNG\r\n\x1a\nnonsense", MAX_FRAME_BYTES).is_none());
        // Two 1×1 frames take 8 bytes.
        assert!(frames(&png(&[RED, GREEN], true), 7).is_none());
        assert!(frames(&png(&[RED, GREEN], true), 8).is_some());
    }
}
