//! Pictures in the timeline are drawn at most `IMAGE_MAX` (400 × 360) logical
//! pixels, but what we download for them can be far bigger: a small file may
//! still be a 4000 × 3000 photo, and encrypted pictures without a thumbnail
//! come whole. GPUI decodes, keeps and uploads every picture at its full
//! size, so one such photo costs about 46 MB and 50 ms of decoding. This
//! scales a too-big still picture down once, off the UI thread, to what the
//! timeline can show.

use std::io::Cursor;

use gpui::ImageFormat;
use image::{DynamicImage, ImageDecoder as _, ImageReader};

/// Longest side, in physical pixels, a picture shown inline needs: the
/// biggest inline box (400 logical pixels) on a 2× screen.
pub const PREVIEW_MAX_SIDE: u32 = 800;

/// The picture to hand to GPUI for an inline preview: `bytes` as they are if
/// they are small enough, may move (GIF, WebP, animated PNG) or cannot be
/// read here; otherwise a copy scaled to fit `max_side`, as PNG if the
/// picture has transparency and as JPEG if not.
pub fn shrink(format: ImageFormat, bytes: &[u8], max_side: u32) -> Option<(ImageFormat, Vec<u8>)> {
    let codec = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        // An animated PNG would lose its motion.
        ImageFormat::Png if !crate::apng::is_apng(bytes) => image::ImageFormat::Png,
        // GIF and WebP may move; BMP and the rest are rare.
        _ => return None,
    };
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), codec)
        .into_dimensions()
        .ok()?;
    if !needs_shrinking(width, height, max_side) {
        return None;
    }
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), codec)
        .into_decoder()
        .ok()?;
    // GPUI turns pictures as their EXIF data says; so must the copy.
    let orientation = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    let scaled = picture.thumbnail(max_side, max_side);

    let mut out = Vec::new();
    if scaled.color().has_alpha() {
        scaled
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .ok()?;
        Some((ImageFormat::Png, out))
    } else {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
            .encode_image(&scaled.to_rgb8())
            .ok()?;
        Some((ImageFormat::Jpeg, out))
    }
}

/// Whether a picture of this size is bigger than an inline preview needs.
pub fn needs_shrinking(width: u32, height: u32, max_side: u32) -> bool {
    width > max_side || height > max_side
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let picture = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, 90])
        });
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
            .encode_image(&picture)
            .expect("encode");
        out
    }

    fn png_with_alpha(width: u32, height: u32) -> Vec<u8> {
        let picture = image::RgbaImage::from_fn(width, height, |x, _| {
            image::Rgba([10, 20, 30, (x % 256) as u8])
        });
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(picture)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode");
        out
    }

    fn size_of(format: ImageFormat, bytes: &[u8]) -> (u32, u32) {
        let codec = match format {
            ImageFormat::Png => image::ImageFormat::Png,
            _ => image::ImageFormat::Jpeg,
        };
        ImageReader::with_format(Cursor::new(bytes), codec)
            .into_dimensions()
            .expect("dimensions")
    }

    #[test]
    fn only_pictures_bigger_than_the_box_shrink() {
        assert!(!needs_shrinking(800, 600, 800));
        assert!(!needs_shrinking(64, 64, 800));
        assert!(needs_shrinking(801, 10, 800));
        assert!(needs_shrinking(10, 4000, 800));
    }

    #[test]
    fn a_big_photo_is_scaled_to_fit_keeping_its_shape() {
        let (format, bytes) = shrink(ImageFormat::Jpeg, &jpeg(2000, 1500), 800).expect("shrunk");
        assert_eq!(format, ImageFormat::Jpeg);
        assert_eq!(size_of(format, &bytes), (800, 600));
    }

    #[test]
    fn a_small_photo_is_left_alone() {
        assert!(shrink(ImageFormat::Jpeg, &jpeg(640, 480), 800).is_none());
    }

    #[test]
    fn transparency_stays_png() {
        let (format, bytes) =
            shrink(ImageFormat::Png, &png_with_alpha(1000, 2000), 800).expect("shrunk");
        assert_eq!(format, ImageFormat::Png);
        assert_eq!(size_of(format, &bytes), (400, 800));
    }

    #[test]
    fn pictures_that_may_move_or_cannot_be_read_are_left_alone() {
        assert!(shrink(ImageFormat::Gif, b"GIF89a....", 800).is_none());
        assert!(shrink(ImageFormat::Webp, b"RIFF\0\0\0\0WEBPVP8 ", 800).is_none());
        assert!(shrink(ImageFormat::Jpeg, b"not a picture", 800).is_none());
    }
}
