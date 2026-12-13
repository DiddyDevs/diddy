//! Pictures in the timeline are drawn at most `IMAGE_MAX` (400 × 360) logical
//! pixels, but what we download for them can be far bigger: a small file may
//! still be a 4000 × 3000 photo, and encrypted pictures without a thumbnail
//! come whole. GPUI decodes, keeps and uploads every picture at its full
//! size, so one such photo costs about 46 MB and 50 ms of decoding. This
//! scales a too-big still picture down once, off the UI thread, to what the
//! timeline can show.

use std::io::Cursor;

use image::{DynamicImage, Frame, ImageDecoder as _, ImageReader};

/// The biggest inline box (400 logical pixels) on a 2× screen.
const PREVIEW_MAX_SIDE: u32 = 800;

/// Decode once, including orientation, and hand GPUI the final BGRA
/// pixels. Animated media has a separate player. If that player declined
/// a large animation, only its first frame belongs in the still cache.
pub fn decode(bytes: &[u8]) -> Option<Frame> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    if picture.width().max(picture.height()) > PREVIEW_MAX_SIDE {
        picture = picture.thumbnail(PREVIEW_MAX_SIDE, PREVIEW_MAX_SIDE);
    }
    let mut buffer = picture.into_rgba8();
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Frame::new(buffer))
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

    #[test]
    fn large_photos_fit_the_box_and_small_ones_keep_their_size() {
        for (size, expected) in [((2000, 1500), (800, 600)), ((640, 480), (640, 480))] {
            let frame = decode(&jpeg(size.0, size.1)).expect("photo");
            assert_eq!(frame.buffer().dimensions(), expected);
        }
    }

    #[test]
    fn transparent_pixels_are_bgra() {
        let frame = decode(&png_with_alpha(50, 40)).expect("png");
        assert_eq!(frame.buffer().get_pixel(7, 0).0, [30, 20, 10, 7]);
    }

    #[test]
    fn fallback_decodes_only_the_first_frame_of_a_gif() {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for red in [255, 0] {
                let pixels = image::RgbaImage::from_pixel(8, 8, image::Rgba([red, 0, 0, 255]));
                encoder.encode_frame(Frame::new(pixels)).expect("gif");
            }
        }
        let frame = decode(&bytes).expect("still");
        assert_eq!(frame.buffer().get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert!(decode(b"not a picture").is_none());
    }
}
