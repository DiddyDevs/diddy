//! HEIC/HEIF photos, as iPhones send them: telling them apart, and turning
//! them into pixels. Neither the `image` crate nor GPUI reads them, so
//! everything that shows a picture comes here for one.
//!
//! The pictures come from strangers: what they claim is checked against
//! [`crate::image_limits`] before anything is decoded, the decoder has a time
//! limit, and a panic in it is one more picture that cannot be shown.
//! AVIF files have the same container and are not taken for HEIC.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use heic::{DecoderConfig, ImageInfo, PixelLayout, Stop, StopReason};
use image::RgbaImage;
use moxcms::{ColorProfile, Layout, TransformOptions};

use crate::image_limits::{MAX_DECODED_BYTES, MAX_SIDE};

/// What senders call these pictures.
const MIME_TYPES: [&str; 4] = [
    "image/heic",
    "image/heif",
    "image/heic-sequence",
    "image/heif-sequence",
];

/// Brands of a file whose pictures are HEVC.
const HEVC_BRANDS: [&[u8; 4]; 8] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"hevm", b"hevs",
];
/// Brands of any HEIF file, whatever its pictures are coded with.
const HEIF_BRANDS: [&[u8; 4]; 2] = [b"mif1", b"msf1"];
const AVIF_BRANDS: [&[u8; 4]; 2] = [b"avif", b"avis"];
/// More brands than any writer lists.
const MAX_BRANDS: usize = 64;

/// The biggest file that is downloaded to be shown as a picture without being
/// asked for: far more than a camera writes.
pub const MAX_PHOTO_BYTES: u64 = 64 * 1024 * 1024;

/// The most pixels we decode, as many as fit [`MAX_DECODED_BYTES`] as RGBA.
const MAX_PIXELS: u64 = MAX_DECODED_BYTES / 4;
/// A 12 megapixel photo takes about a second; a file built to keep the
/// decoder busy is given up after this.
const TIME_LIMIT: Duration = Duration::from_secs(30);
/// More threads decode a photo little faster and hold more memory.
const THREADS: usize = 4;

/// Whether `bytes` are a HEIC/HEIF picture, going by the brands in its `ftyp`
/// box.
pub fn is_heic(bytes: &[u8]) -> bool {
    let Some(header) = bytes.first_chunk::<12>() else {
        return false;
    };
    if &header[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let major = [header[8], header[9], header[10], header[11]];
    // The compatible brands follow the minor version.
    let compatible = bytes
        .get(16..size.min(bytes.len()))
        .unwrap_or_default()
        .as_chunks::<4>()
        .0;
    let brands = || {
        std::iter::once(&major)
            .chain(compatible)
            .take(MAX_BRANDS + 1)
    };
    let has = |wanted: &[&[u8; 4]]| brands().any(|brand| wanted.contains(&brand));
    !AVIF_BRANDS.contains(&&major) && (has(&HEVC_BRANDS) || has(&HEIF_BRANDS) && !has(&AVIF_BRANDS))
}

/// Whether a message says that its file is a HEIC/HEIF picture, by its type or
/// its name. Only the bytes can tell for sure ([`is_heic`]).
pub fn named_heic(mimetype: Option<&str>, filename: &str) -> bool {
    let by_type = mimetype
        .and_then(|mimetype| mimetype.split(';').next())
        .is_some_and(|essence| {
            MIME_TYPES
                .iter()
                .any(|known| essence.trim().eq_ignore_ascii_case(known))
        });
    by_type
        || filename.rsplit_once('.').is_some_and(|(_, extension)| {
            extension.eq_ignore_ascii_case("heic") || extension.eq_ignore_ascii_case("heif")
        })
}

/// Whether a file (`m.file`) is shown as a photo: many clients send HEIC that
/// way. One that turns out to be something else is offered as a file again.
pub fn file_is_photo(mimetype: Option<&str>, filename: &str, size: Option<u64>) -> bool {
    named_heic(mimetype, filename) && size.is_none_or(|size| size <= MAX_PHOTO_BYTES)
}

/// The width and height the picture is shown at, read from the headers.
/// `None` if they cannot be read.
pub(crate) fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let info = guarded(|| ImageInfo::from_bytes(bytes).ok())?;
    Some((info.width, info.height))
}

/// The primary picture of a HEIC/HEIF file as sRGB with its alpha, turned,
/// mirrored and cropped as the file says (the EXIF orientation says the same
/// once more and is not applied). `None` if it cannot be decoded or does not
/// fit the limits. Slow: call it off the UI thread.
pub fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    decode_within(bytes, TIME_LIMIT)
}

fn decode_within(bytes: &[u8], time: Duration) -> Option<RgbaImage> {
    guarded(|| {
        let info = ImageInfo::from_bytes(bytes)
            .map_err(|error| tracing::debug!("reading a HEIC header failed: {error}"))
            .ok()?;
        if !fits(info.width, info.height) {
            tracing::debug!("a HEIC of {}x{} is too big", info.width, info.height);
            return None;
        }
        let mut limits = heic::Limits::default();
        limits.max_width = Some(u64::from(MAX_SIDE));
        limits.max_height = Some(u64::from(MAX_SIDE));
        limits.max_pixels = Some(MAX_PIXELS);
        // Its own estimate counts the coded planes next to the pixels.
        limits.max_memory_bytes = Some(2 * MAX_DECODED_BYTES);
        let deadline = Deadline {
            time,
            end: OnceLock::new(),
        };
        let output = DecoderConfig::new()
            .decode_request(bytes)
            .with_output_layout(PixelLayout::Rgba8)
            .with_limits(&limits)
            .with_max_threads(THREADS)
            .with_stop(&deadline)
            .decode()
            .map_err(|error| tracing::debug!("decoding a HEIC failed: {error}"))
            .ok()?;
        let mut picture = RgbaImage::from_raw(output.width, output.height, output.data)?;
        if let Some(profile) = source_profile(info.icc_profile.as_deref(), info.color_primaries) {
            to_srgb(&mut picture, &profile);
        }
        Some(picture)
    })
}

fn fits(width: u32, height: u32) -> bool {
    width <= MAX_SIDE && height <= MAX_SIDE && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

/// A panic of the decoder costs the one picture, not the app.
fn guarded<T>(read: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(read)).ok().flatten()
}

/// Stops the decoder once `time` has passed since it first asked.
struct Deadline {
    time: Duration,
    end: OnceLock<Instant>,
}

impl Stop for Deadline {
    fn check(&self) -> Result<(), StopReason> {
        let now = Instant::now();
        let end = *self.end.get_or_init(|| now + self.time);
        if now < end {
            Ok(())
        } else {
            Err(StopReason::TimedOut)
        }
    }
}

/// The colour space the pixels have to be converted from, if it is not sRGB or
/// close to it: the ICC profile of the file (iPhones embed Display P3), else
/// Display P3 when only the colour box names it.
fn source_profile(icc: Option<&[u8]>, primaries: u16) -> Option<ColorProfile> {
    /// The code of Display P3's primaries in the colour box.
    const DISPLAY_P3: u16 = 12;
    match icc {
        Some(icc) => ColorProfile::new_from_slice(icc).ok(),
        None => (primaries == DISPLAY_P3).then(ColorProfile::new_display_p3),
    }
}

/// Converts the pixels from `profile` to sRGB, a row at a time. A profile that
/// cannot be used for RGB pixels leaves them as they are.
fn to_srgb(picture: &mut RgbaImage, profile: &ColorProfile) {
    let Ok(transform) = profile.create_transform_8bit(
        Layout::Rgba,
        &ColorProfile::new_srgb(),
        Layout::Rgba,
        TransformOptions::default(),
    ) else {
        return;
    };
    let stride = picture.width() as usize * 4;
    if stride == 0 {
        return;
    }
    let mut converted = vec![0; stride];
    for row in picture.chunks_exact_mut(stride) {
        if transform.transform(row, &mut converted).is_ok() {
            row.copy_from_slice(&converted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, imageops};

    // Made by `fixtures/heif/generate.py`.
    const PLAIN: &[u8] = include_bytes!("fixtures/heif/plain.heic");
    const GRID: &[u8] = include_bytes!("fixtures/heif/grid.heic");
    const ROTATED: &[u8] = include_bytes!("fixtures/heif/rotated.heic");
    const MIRRORED: &[u8] = include_bytes!("fixtures/heif/mirrored.heic");
    const ALPHA: &[u8] = include_bytes!("fixtures/heif/alpha.heic");
    const TEN_BIT: &[u8] = include_bytes!("fixtures/heif/ten_bit.heic");
    const LIMITED: &[u8] = include_bytes!("fixtures/heif/limited_bt709.heic");
    const P3_ICC: &[u8] = include_bytes!("fixtures/heif/p3_icc.heic");
    const P3_NCLX: &[u8] = include_bytes!("fixtures/heif/p3_nclx.heic");

    /// The picture `quarters` of the generator draws.
    fn quarters(width: u32, height: u32) -> RgbaImage {
        let mark =
            |x, y| (width / 16..width / 4).contains(&x) && (height / 16..height / 4).contains(&y);
        RgbaImage::from_fn(width, height, |x, y| {
            let [r, g, b] = match (x < width / 2, y < height / 2) {
                _ if mark(x, y) => [10, 10, 10],
                (true, true) => [220, 30, 30],
                (false, true) => [30, 180, 40],
                (true, false) => [30, 60, 210],
                (false, false) => [200, 200, 200],
            };
            Rgba([r, g, b, 255])
        })
    }

    /// Lossy coding and half-resolution colour blur the edges, so the average
    /// difference is what counts. A wrong orientation, range, matrix or tile
    /// order is far beyond it.
    #[track_caller]
    fn assert_close(decoded: &RgbaImage, expected: &RgbaImage) {
        assert_eq!(decoded.dimensions(), expected.dimensions());
        let total: u64 = decoded
            .iter()
            .zip(expected.iter())
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        let average = total as f64 / decoded.len() as f64;
        assert!(average < 3.0, "average difference {average}");
    }

    fn ftyp(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compatible.len() as u32;
        let mut bytes = size.to_be_bytes().to_vec();
        bytes.extend_from_slice(b"ftyp");
        bytes.extend_from_slice(major);
        bytes.extend_from_slice(&[0; 4]);
        for brand in compatible {
            bytes.extend_from_slice(*brand);
        }
        bytes
    }

    #[test]
    fn the_brands_tell_heic_apart() {
        for major in [
            b"heic", b"heix", b"heim", b"heis", b"hevc", b"mif1", b"msf1",
        ] {
            assert!(is_heic(&ftyp(major, &[])), "{major:?}");
        }
        assert!(is_heic(&ftyp(b"mif1", &[b"miaf", b"heic"])));
        assert!(is_heic(&ftyp(b"XXXX", &[b"heic"])));
        assert!(is_heic(PLAIN));
        assert!(is_heic(GRID));
        // AVIF shares the container.
        assert!(!is_heic(&ftyp(b"avif", &[b"mif1", b"miaf"])));
        assert!(!is_heic(&ftyp(b"avis", &[b"msf1"])));
        assert!(!is_heic(&ftyp(b"mif1", &[b"avif", b"miaf"])));
        // A video, a picture of another kind, and too little to tell.
        assert!(!is_heic(&ftyp(b"isom", &[b"mp42", b"avc1"])));
        assert!(!is_heic(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"));
        assert!(!is_heic(&ftyp(b"heic", &[])[..11]));
        assert!(!is_heic(b""));
        // Brands past the end of the box are not the file's.
        let mut short = ftyp(b"isom", &[b"heic"]);
        short[3] = 16;
        assert!(!is_heic(&short));
        // A box that claims more than there is.
        let mut long = ftyp(b"mif1", &[b"heic"]);
        long[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(is_heic(&long));
    }

    #[test]
    fn a_message_can_name_a_heic_by_type_or_extension() {
        for (mimetype, name) in [
            (Some("image/heic"), "photo"),
            (Some("IMAGE/HEIF; q=1"), "photo.jpg"),
            (Some("image/heic-sequence"), ""),
            (None, "IMG_0001.HEIC"),
            (Some("application/octet-stream"), "a.heif"),
        ] {
            assert!(named_heic(mimetype, name), "{mimetype:?} {name}");
        }
        for (mimetype, name) in [
            (Some("image/avif"), "a.avif"),
            (Some("image/jpeg"), "a.jpg"),
            (None, "heic"),
            (None, "a.heic.zip"),
            (None, ""),
        ] {
            assert!(!named_heic(mimetype, name), "{mimetype:?} {name}");
        }
    }

    #[test]
    fn a_huge_file_is_not_downloaded_as_a_photo() {
        assert!(file_is_photo(None, "a.heic", None));
        assert!(file_is_photo(None, "a.heic", Some(MAX_PHOTO_BYTES)));
        assert!(!file_is_photo(None, "a.heic", Some(MAX_PHOTO_BYTES + 1)));
        assert!(!file_is_photo(None, "a.pdf", Some(10)));
    }

    #[test]
    fn the_primary_picture_is_decoded() {
        // The file holds a grey 32 x 32 picture before the primary one.
        assert_close(&decode(PLAIN).expect("plain"), &quarters(96, 64));
        assert_eq!(dimensions(PLAIN), Some((96, 64)));
    }

    #[test]
    fn a_grid_of_tiles_is_put_together_and_cropped() {
        assert_close(&decode(GRID).expect("grid"), &quarters(160, 112));
        assert_eq!(dimensions(GRID), Some((160, 112)));
    }

    #[test]
    fn rotation_and_mirroring_are_applied_once() {
        // Turned a quarter clockwise, although EXIF asks for that as well.
        let rotated = imageops::rotate90(&quarters(160, 112));
        assert_close(&decode(ROTATED).expect("rotated"), &rotated);
        assert_eq!(dimensions(ROTATED), Some((112, 160)));
        let transposed = imageops::flip_horizontal(&imageops::rotate90(&quarters(96, 64)));
        assert_close(&decode(MIRRORED).expect("mirrored"), &transposed);
    }

    #[test]
    fn alpha_is_kept() {
        let mut expected = quarters(96, 64);
        for (x, _, pixel) in expected.enumerate_pixels_mut() {
            // As `numpy.linspace(0, 255, 96)` cut to whole numbers.
            pixel.0[3] = (x * 255 / 95) as u8;
        }
        assert_close(&decode(ALPHA).expect("alpha"), &expected);
    }

    #[test]
    fn ten_bits_and_the_limited_range_give_the_same_colours() {
        assert_close(&decode(TEN_BIT).expect("10 bit"), &quarters(96, 64));
        assert_close(&decode(LIMITED).expect("limited range"), &quarters(96, 64));
    }

    #[test]
    fn display_p3_becomes_srgb() {
        // (200, 100, 50) in Display P3 is (215, 93, 31) in sRGB.
        for file in [P3_ICC, P3_NCLX] {
            let picture = decode(file).expect("p3");
            let [r, g, b, a] = picture.get_pixel(32, 32).0;
            assert!(
                r.abs_diff(215) <= 3 && g.abs_diff(93) <= 3 && b.abs_diff(31) <= 3,
                "{r} {g} {b}"
            );
            assert_eq!(a, 255);
        }
    }

    #[test]
    fn a_truncated_file_is_no_picture() {
        for file in [PLAIN, GRID, ALPHA] {
            for length in (0..file.len()).step_by(29) {
                let picture = decode(&file[..length]);
                if length < file.len() / 2 {
                    assert!(picture.is_none(), "{length} of {}", file.len());
                }
            }
        }
        assert!(decode(b"").is_none());
        assert!(decode(b"not a picture").is_none());
        assert!(decode(&ftyp(b"heic", &[])).is_none());
    }

    #[test]
    fn a_corrupted_file_does_not_crash() {
        // Deterministic noise (xorshift): every run damages the same bytes.
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        for file in [PLAIN, ROTATED, TEN_BIT] {
            for _ in 0..100 {
                let mut damaged = file.to_vec();
                for _ in 0..=next(6) {
                    let at = next(damaged.len());
                    damaged[at] = next(256) as u8;
                }
                if let Some(picture) = decode(&damaged) {
                    assert!(fits(picture.width(), picture.height()));
                }
                let _ = dimensions(&damaged);
            }
        }
    }

    #[test]
    fn a_file_claiming_a_huge_picture_is_refused() {
        let mut bomb = GRID.to_vec();
        let mut claims = 0;
        for at in 0..bomb.len() - 16 {
            if &bomb[at..at + 4] == b"ispe" {
                // Version and flags, then width and height.
                bomb[at + 8..at + 12].copy_from_slice(&30_000_u32.to_be_bytes());
                bomb[at + 12..at + 16].copy_from_slice(&30_000_u32.to_be_bytes());
                claims += 1;
            }
        }
        assert!(claims > 0);
        assert!(decode(&bomb).is_none());
        assert!(!fits(MAX_SIDE, MAX_SIDE));
        assert!(!fits(MAX_SIDE + 1, 1));
        assert!(fits(8064, 6048), "a 48 megapixel photo");
    }

    #[test]
    fn a_decoder_that_takes_too_long_is_stopped() {
        assert!(decode_within(GRID, Duration::ZERO).is_none());
    }
}
