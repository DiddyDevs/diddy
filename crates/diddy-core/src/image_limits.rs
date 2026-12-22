//! How big a picture may be once decoded. Pictures come from other people
//! and other servers, and a file of a few kilobytes can claim 30000 × 30000
//! pixels (3.6 GB as RGBA) or thousands of frames. The `image` crate only
//! applies its own limits in `ImageReader::decode`, and GPUI decodes the
//! bytes it is given without any, so every picture is measured here first,
//! from its headers, before anything is allocated for it. HEIC photos, which
//! neither of them reads, are measured and decoded by [`crate::heif`].

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, Limits};

/// The longest side we decode. Larger pictures are refused, not scaled:
/// decoding them is what costs the memory.
pub const MAX_SIDE: u32 = 16_384;

/// The most memory one picture may take once decoded, all its frames
/// together: a 64-megapixel photo, or an animation of 64 frames of 1000 ×
/// 1000 pixels.
pub const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;

/// Frames of an animation are RGBA, 4 bytes a pixel.
const FRAME_PIXEL_BYTES: u64 = 4;

/// What kind of file a picture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureFormat {
    /// One the `image` crate and GPUI read.
    Image(ImageFormat),
    /// HEIC/HEIF, which has to be converted ([`crate::heif`]).
    Heic,
}

/// The limits for the `image` crate's decoders.
pub fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    limits
}

/// What a picture says about itself in its headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measure {
    pub format: PictureFormat,
    pub width: u32,
    pub height: u32,
    /// 1 for a still picture.
    pub frames: u64,
    /// The buffer one decoded frame takes, as the decoder reports it.
    pub frame_bytes: u64,
}

impl Measure {
    /// The memory all frames take once decoded. Every frame of a GIF, WebP
    /// or APNG is decoded to the size of the whole canvas.
    pub fn decoded_bytes(&self) -> u64 {
        let canvas = u64::from(self.width) * u64::from(self.height) * FRAME_PIXEL_BYTES;
        if self.frames > 1 {
            canvas.saturating_mul(self.frames)
        } else {
            self.frame_bytes.max(canvas)
        }
    }

    /// Whether the picture may be decoded within `budget` bytes.
    pub fn fits(&self, budget: u64) -> bool {
        self.width <= MAX_SIDE && self.height <= MAX_SIDE && self.decoded_bytes() <= budget
    }
}

/// Reads a picture's size and frame count from its headers, without
/// decoding any pixels. `None` if it is not a picture we can decode.
pub fn measure(bytes: &[u8]) -> Option<Measure> {
    if crate::heif::is_heic(bytes) {
        let (width, height) = crate::heif::dimensions(bytes)?;
        return Some(Measure {
            format: PictureFormat::Heic,
            width,
            height,
            frames: 1,
            frame_bytes: u64::from(width) * u64::from(height) * FRAME_PIXEL_BYTES,
        });
    }
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    // No limits here: this only reads headers, and the caller decides.
    let mut reader = reader;
    reader.no_limits();
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    Some(Measure {
        format: PictureFormat::Image(format),
        width,
        height,
        frames: frame_count(format, bytes),
        frame_bytes: decoder.total_bytes(),
    })
}

/// Whether `bytes` are a picture that decodes within `budget`.
pub fn fits(bytes: &[u8], budget: u64) -> bool {
    measure(bytes).is_some_and(|measure| measure.fits(budget))
}

/// Decodes the first frame of a picture, turned the way it is to be shown
/// (EXIF rotation, or what a HEIC file says), if it fits
/// [`MAX_DECODED_BYTES`].
pub fn decode(bytes: &[u8]) -> Option<(PictureFormat, DynamicImage)> {
    if crate::heif::is_heic(bytes) {
        let picture = crate::heif::decode(bytes)?;
        return Some((PictureFormat::Heic, DynamicImage::ImageRgba8(picture)));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    reader.limits(limits());
    // Checks the size against the limits.
    let mut decoder = reader.into_decoder().ok()?;
    // `from_decoder` does not reserve against the limits, so do it here.
    limits().reserve(decoder.total_bytes()).ok()?;
    let orientation = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        picture.apply_orientation(orientation);
    }
    Some((PictureFormat::Image(format), picture))
}

/// How many frames a picture has, counted from its container: the image
/// descriptors of a GIF, the `ANMF` chunks of a WebP, the `fcTL` chunks of
/// an APNG. Never less than 1; a broken file counts what is there.
pub fn frame_count(format: ImageFormat, bytes: &[u8]) -> u64 {
    let frames = match format {
        ImageFormat::Gif => gif_frames(bytes),
        ImageFormat::WebP => riff_chunks(bytes, b"ANMF"),
        ImageFormat::Png => png_chunks(bytes, b"fcTL"),
        _ => 1,
    };
    frames.max(1)
}

fn gif_frames(bytes: &[u8]) -> u64 {
    // Header (6) and logical screen descriptor (7).
    let Some(&packed) = bytes.get(10) else {
        return 0;
    };
    let mut pos = 13 + color_table(packed);
    let mut frames = 0;
    loop {
        match bytes.get(pos) {
            // Image descriptor: 9 bytes, a local colour table, the LZW code
            // size, then data sub-blocks.
            Some(0x2C) => {
                let Some(&packed) = bytes.get(pos + 9) else {
                    return frames;
                };
                frames += 1;
                pos += 10 + color_table(packed) + 1;
                match skip_sub_blocks(bytes, pos) {
                    Some(next) => pos = next,
                    None => return frames,
                }
            }
            // Extension: a label, then data sub-blocks.
            Some(0x21) => match skip_sub_blocks(bytes, pos + 2) {
                Some(next) => pos = next,
                None => return frames,
            },
            // Trailer, or something that is no GIF block.
            _ => return frames,
        }
    }
}

/// The size of the colour table a GIF packed byte announces.
fn color_table(packed: u8) -> usize {
    if packed & 0x80 == 0 {
        0
    } else {
        3 << ((packed & 0x07) + 1)
    }
}

/// The position after the sub-blocks starting at `pos`, or `None` if they
/// run past the end.
fn skip_sub_blocks(bytes: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let size = usize::from(*bytes.get(pos)?);
        pos += 1;
        if size == 0 {
            return Some(pos);
        }
        pos += size;
    }
}

/// Counts the chunks of `kind` in a RIFF (WebP) file, including those
/// nested in `ANIM`-less layouts; animation frames sit at the top level.
fn riff_chunks(bytes: &[u8], kind: &[u8; 4]) -> u64 {
    let mut pos = 12;
    let mut count = 0;
    while let Some(header) = bytes.get(pos..pos + 8) {
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if &header[..4] == kind {
            count += 1;
        }
        // Chunks are padded to an even size.
        let Some(next) = size
            .checked_add(size & 1)
            .and_then(|padded| padded.checked_add(pos + 8))
        else {
            break;
        };
        pos = next;
    }
    count
}

/// Counts the chunks of `kind` in a PNG file.
fn png_chunks(bytes: &[u8], kind: &[u8; 4]) -> u64 {
    let mut pos = 8;
    let mut count = 0;
    while let Some(header) = bytes.get(pos..pos + 8) {
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if &header[4..8] == kind {
            count += 1;
        }
        // Length, type, data and CRC.
        let Some(next) = length
            .checked_add(12)
            .and_then(|skip| skip.checked_add(pos))
        else {
            break;
        };
        pos = next;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Frame, RgbaImage};

    fn gif(frames: usize, size: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut out);
            for ix in 0..frames {
                let pixels = RgbaImage::from_pixel(size, size, image::Rgba([ix as u8, 0, 0, 255]));
                encoder.encode_frame(Frame::new(pixels)).expect("gif");
            }
        }
        out
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::new_rgba8(width, height)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .expect("png");
        out
    }

    /// A PNG whose header claims `width` × `height` but that has no pixels.
    fn png_claiming(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = png(1, 1);
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        // Fix the IHDR CRC so the decoder accepts the header.
        let crc = crc32(&bytes[12..29]);
        bytes[29..33].copy_from_slice(&crc.to_be_bytes());
        bytes
    }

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

    #[test]
    fn gif_frames_are_counted_without_decoding() {
        assert_eq!(frame_count(ImageFormat::Gif, &gif(1, 4)), 1);
        assert_eq!(frame_count(ImageFormat::Gif, &gif(5, 4)), 5);
        let full = gif(5, 4);
        // A cut-off file counts the frames that are there.
        assert!(frame_count(ImageFormat::Gif, &full[..full.len() / 2]) < 5);
        assert_eq!(frame_count(ImageFormat::Gif, b"GIF89a"), 1);
    }

    #[test]
    fn webp_and_png_frames_are_their_chunks() {
        let mut webp = b"RIFF\0\0\0\0WEBP".to_vec();
        for kind in [b"VP8X", b"ANIM", b"ANMF", b"ANMF", b"ANMF"] {
            webp.extend_from_slice(kind);
            webp.extend_from_slice(&3u32.to_le_bytes());
            webp.extend_from_slice(&[0, 0, 0, 0]); // 3 bytes and padding
        }
        assert_eq!(frame_count(ImageFormat::WebP, &webp), 3);
        assert_eq!(frame_count(ImageFormat::Png, &png(2, 2)), 1);
        assert_eq!(frame_count(ImageFormat::Jpeg, b""), 1);
    }

    #[test]
    fn a_small_file_claiming_huge_dimensions_does_not_fit() {
        let bomb = png_claiming(30_000, 30_000);
        assert!(bomb.len() < 100);
        let measure = measure(&bomb).expect("header");
        assert_eq!((measure.width, measure.height), (30_000, 30_000));
        assert!(!measure.fits(MAX_DECODED_BYTES));
        assert!(decode(&bomb).is_none());

        // Within the sides, but too much memory.
        let wide = png_claiming(MAX_SIDE, MAX_SIDE);
        assert!(!fits(&wide, MAX_DECODED_BYTES));
        assert!(decode(&wide).is_none());
    }

    #[test]
    fn animations_count_every_frame_at_canvas_size() {
        let animation = gif(5, 8);
        let measure = measure(&animation).expect("gif");
        assert_eq!(measure.frames, 5);
        assert_eq!(measure.decoded_bytes(), 5 * 8 * 8 * 4);
        assert!(measure.fits(5 * 8 * 8 * 4));
        assert!(!measure.fits(5 * 8 * 8 * 4 - 1));
    }

    #[test]
    fn heic_is_measured_and_decoded_like_any_picture() {
        let bytes = include_bytes!("fixtures/heif/rotated.heic");
        let measure = measure(bytes).expect("header");
        assert_eq!(measure.format, PictureFormat::Heic);
        assert_eq!((measure.width, measure.height), (112, 160));
        assert!(measure.fits(112 * 160 * 4));
        assert!(!fits(bytes, 112 * 160 * 4 - 1));
        let (format, picture) = decode(bytes).expect("heic");
        assert_eq!(format, PictureFormat::Heic);
        assert_eq!((picture.width(), picture.height()), (112, 160));
    }

    #[test]
    fn ordinary_pictures_decode() {
        let (format, picture) = decode(&png(40, 30)).expect("png");
        assert_eq!(format, PictureFormat::Image(ImageFormat::Png));
        assert_eq!((picture.width(), picture.height()), (40, 30));
        assert!(fits(&png(40, 30), MAX_DECODED_BYTES));
        assert!(!fits(b"not a picture", MAX_DECODED_BYTES));
    }
}
