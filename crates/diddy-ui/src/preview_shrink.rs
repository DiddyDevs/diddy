//! Pictures in the timeline are drawn at most `IMAGE_MAX` (400 × 360) logical
//! pixels, but what we download for them can be far bigger: a small file may
//! still be a 4000 × 3000 photo, and encrypted pictures without a thumbnail
//! come whole. GPUI decodes, keeps and uploads every picture at its full
//! size, so one such photo costs about 46 MB and 50 ms of decoding. This
//! scales a too-big still picture down once, off the UI thread, to what the
//! timeline can show on this screen ([`side`]).

use std::sync::atomic::{AtomicU32, Ordering};

use image::{DynamicImage, Frame, RgbaImage};

/// The longest side of an inline picture on the sharpest screen a window was
/// on, in its pixels. Until a window says so, for a 2× screen.
static SIDE: AtomicU32 = AtomicU32::new(0);

/// The longest side to decode an inline picture to.
pub fn side() -> u32 {
    match SIDE.load(Ordering::Relaxed) {
        0 => side_at(2.),
        side => side,
    }
}

/// The biggest inline box (400 logical pixels) in physical pixels.
fn side_at(scale_factor: f32) -> u32 {
    (crate::media_model::IMAGE_MAX.0 * scale_factor.clamp(1., 2.)).ceil() as u32
}

/// A window is drawn at `scale_factor`. Whether pictures decoded before are
/// too small for it.
pub fn drawn_at(scale_factor: f32) -> bool {
    let before = SIDE.fetch_max(side_at(scale_factor), Ordering::Relaxed);
    before != 0 && before < side_at(scale_factor)
}

/// Decode once, including orientation, and hand GPUI the final BGRA
/// pixels. Animated media has a separate player. If that player declined
/// a large animation, only its first frame belongs in the still cache.
/// A picture too big to decode at all ([`diddy_core::image_limits`]) is
/// `None`, like one that is broken. At most `side` pixels long.
pub fn decode(bytes: &[u8], side: u32) -> Option<Frame> {
    decode_with_size(bytes, side).map(|(frame, _)| frame)
}

pub fn decode_with_size(bytes: &[u8], side: u32) -> Option<(Frame, (u32, u32))> {
    let (picture, natural) = picture(bytes, side)?;
    Some((bgra(picture.into_rgba8()), natural))
}

/// The picture, upright and at most `side` pixels long, and the size it has in the file.
pub fn picture(bytes: &[u8], side: u32) -> Option<(DynamicImage, (u32, u32))> {
    let (_, mut picture) = diddy_core::image_limits::decode(bytes)?;
    let natural = (picture.width(), picture.height());
    if natural.0.max(natural.1) > side {
        picture = picture.thumbnail(side, side);
    }
    Some((picture, natural))
}

/// The size [`picture`] gives one of `natural` size.
#[cfg(any(target_family = "wasm", test))]
fn shrunk(natural: (u32, u32), side: u32) -> (u32, u32) {
    let longer = natural.0.max(natural.1);
    if longer <= side {
        return natural;
    }
    let ratio = f64::from(side) / f64::from(longer);
    let scaled = |of: u32| ((f64::from(of) * ratio).round() as u32).max(1);
    (scaled(natural.0), scaled(natural.1))
}

/// The most pixels of a canvas on an iPhone; a bigger one stays empty.
#[cfg(any(target_family = "wasm", test))]
const MAX_CANVAS: u64 = 4096 * 4096;

/// The size in which the browser is to hand over a picture of `natural` size, or `None` if that
/// is too big for its canvas.
#[cfg(any(target_family = "wasm", test))]
pub fn browser_size(natural: (u32, u32), side: u32) -> Option<(u32, u32)> {
    let size = shrunk(natural, side);
    (u64::from(size.0) * u64::from(size.1) <= MAX_CANVAS).then_some(size)
}

/// The type under which the browser decodes a picture, or `None` if the Rust decoder has to: for
/// formats not every browser reads, and turned pictures other than JPEG, as not every browser
/// turns those.
#[cfg(any(target_family = "wasm", test))]
pub fn browser_type(picture: &diddy_core::image_limits::Upright) -> Option<&'static str> {
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};
    match picture.format {
        Jpeg => Some("image/jpeg"),
        _ if picture.turned => None,
        Png => Some("image/png"),
        Gif => Some("image/gif"),
        WebP => Some("image/webp"),
        _ => None,
    }
}

/// Decoded pixels as GPUI paints them.
pub fn bgra(mut buffer: RgbaImage) -> Frame {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Frame::new(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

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
        for (size, expected) in [((1000, 750), (800, 600)), ((640, 480), (640, 480))] {
            let frame = decode(&jpeg(size.0, size.1), 800).expect("photo");
            assert_eq!(frame.buffer().dimensions(), expected);
        }
    }

    #[test]
    fn the_browser_scales_to_the_size_the_rust_decoder_does() {
        for natural in [(1000, 750), (333, 1000), (801, 800), (1999, 1), (640, 480)] {
            for side in [32, 97, 800, u32::MAX] {
                let (picture, _) = picture(&jpeg(natural.0, natural.1), side).expect("photo");
                let size = (picture.width(), picture.height());
                assert_eq!(
                    browser_size(natural, side),
                    Some(size),
                    "{natural:?} {side}"
                );
            }
        }
        // A 48-megapixel photo is too big for the canvas of an iPhone, unless scaled.
        assert_eq!(browser_size((8000, 6000), u32::MAX), None);
        assert_eq!(browser_size((8000, 6000), 800), Some((800, 600)));
    }

    #[test]
    fn the_browser_decodes_what_every_browser_shows_alike() {
        use image::ImageFormat;
        let of = |format, turned| {
            browser_type(&diddy_core::image_limits::Upright {
                format,
                width: 4,
                height: 3,
                turned,
            })
        };
        assert_eq!(of(ImageFormat::Jpeg, true), Some("image/jpeg"));
        assert_eq!(of(ImageFormat::WebP, false), Some("image/webp"));
        assert_eq!(of(ImageFormat::WebP, true), None);
        assert_eq!(of(ImageFormat::Png, true), None);
        assert_eq!(of(ImageFormat::Tiff, false), None);
    }

    #[test]
    fn pictures_get_the_pixels_of_the_screen() {
        assert_eq!(side_at(1.), 400);
        assert_eq!(side_at(1.25), 500);
        assert_eq!(side_at(3.), 800);
    }

    #[test]
    fn transparent_pixels_are_bgra() {
        let frame = decode(&png_with_alpha(50, 40), 800).expect("png");
        assert_eq!(frame.buffer().get_pixel(7, 0).0, [30, 20, 10, 7]);
    }

    #[test]
    fn heic_photos_are_shown_upright_like_other_pictures() {
        let heic = include_bytes!("../../diddy-core/src/fixtures/heif/rotated.heic");
        let frame = decode(heic, 800).expect("heic");
        assert_eq!(frame.buffer().dimensions(), (112, 160));
        // Turned a quarter, so the blue quarter is at the top left; BGRA.
        let [b, g, r, a] = frame.buffer().get_pixel(28, 40).0;
        assert!(b > 180 && g < 90 && r < 60 && a == 255, "{b} {g} {r} {a}");
        assert!(decode(&heic[..heic.len() / 2], 800).is_none());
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
        let frame = decode(&bytes, 800).expect("still");
        assert_eq!(frame.buffer().get_pixel(0, 0).0, [0, 0, 255, 255]);
        assert!(decode(b"not a picture", 800).is_none());
    }
}
