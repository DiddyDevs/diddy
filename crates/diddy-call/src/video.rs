//! Converting decoded video to what the UI paints.
//!
//! LiveKit hands out planar YUV (I420); GPUI wants BGRA, four bytes for every
//! pixel, and keeps it in memory and on the graphics card. So a picture is
//! converted in the size it is drawn at ([`picture_size`]) and shrunk only
//! once, by a filter that keeps text legible.

use crate::view::{Drawn, VideoFrame};

mod scale;
use scale::{Plane, scale};

/// The shortest time between two pictures of a video that the UI paints, in
/// milliseconds: 30 a second, as many as cameras send.
pub const FRAME_INTERVAL_MS: u64 = 33;

/// A borrowed I420 image with arbitrary row strides.
pub struct I420<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub stride_y: u32,
    pub stride_u: u32,
    pub stride_v: u32,
}

impl I420<'_> {
    /// Brightness and colours. `None` for an empty image, or planes that are too short for the
    /// declared size (a corrupt frame must not panic the media thread).
    fn planes(&self) -> Option<[Plane<'_>; 3]> {
        let (width, height) = (self.width, self.height);
        if width == 0 || height == 0 {
            return None;
        }
        let (chroma_w, chroma_h) = (width.div_ceil(2), height.div_ceil(2));
        let plane = |data, stride: u32, width: u32, height: u32| {
            let plane = Plane {
                data,
                stride: stride as usize,
                width: width as usize,
                height: height as usize,
            };
            let needed = plane.stride * (plane.height - 1) + plane.width;
            (plane.stride >= plane.width && plane.data.len() >= needed).then_some(plane)
        };
        Some([
            plane(self.y, self.stride_y, width, height)?,
            plane(self.u, self.stride_u, chroma_w, chroma_h)?,
            plane(self.v, self.stride_v, chroma_w, chroma_h)?,
        ])
    }

    /// Whether the planes are as long as the declared size needs.
    pub fn is_whole(&self) -> bool {
        self.planes().is_some()
    }
}

/// A decoded picture that is kept as it came, for a viewer whose graphics card converts it. It goes
/// back to the decoder when the last one lets go of it.
pub trait Planar: std::fmt::Debug + Send + Sync {
    /// Upright and whole. `None` if it has no such planes.
    fn planes(&self) -> Option<I420<'_>>;
}

/// Up to this many pixels on its longer side, a picture is converted by the processor: that is
/// quickly done, and the graphics card would be sent all pixels of a picture that shows few.
const SMALL: u32 = 128;

/// Whether a picture shown in this size is worth the graphics card's while.
pub fn is_for_graphics_card((width, height): (u32, u32)) -> bool {
    width.max(height) > SMALL
}

/// BT.601 limited range, which is what WebRTC encodes.
#[cfg(any(test, not(feature = "livekit")))]
fn yuv_to_bgra(y: u8, u: u8, v: u8) -> [u8; 4] {
    let c = i32::from(y) - 16;
    let d = i32::from(u) - 128;
    let e = i32::from(v) - 128;
    let r = (298 * c + 409 * e + 128) >> 8;
    let g = (298 * c - 100 * d - 208 * e + 128) >> 8;
    let b = (298 * c + 516 * d + 128) >> 8;
    let clamp = |x: i32| x.clamp(0, 255) as u8;
    [clamp(b), clamp(g), clamp(r), 255]
}

/// With more of its pixels than this on screen, a picture is kept whole: a
/// smaller one would save little, and the whole one is there for a closer look.
const NEARLY_WHOLE: f64 = 0.8;

/// The size to convert a `width` x `height` picture to that is `drawn` like
/// this: as many pixels as it covers on the screen, never more than it has.
pub fn picture_size(width: u32, height: u32, drawn: Drawn) -> (u32, u32) {
    let scale = drawn_scale(width, height, drawn);
    if scale * scale > NEARLY_WHOLE {
        return (width, height);
    }
    let side = |side: u32| ((f64::from(side) * scale).round() as u32).clamp(1, side.max(1));
    (side(width), side(height))
}

/// How many pixels of the screen a pixel of the picture covers along one side.
fn drawn_scale(width: u32, height: u32, drawn: Drawn) -> f64 {
    let across = f64::from(drawn.width) / f64::from(width.max(1));
    let down = f64::from(drawn.height) / f64::from(height.max(1));
    if drawn.fills {
        across.max(down)
    } else {
        across.min(down)
    }
}

/// How large a `width` x `height` picture is on the screen, what is cut off
/// included.
#[cfg(any(feature = "livekit", target_family = "wasm", test))]
pub(crate) fn size_on_screen(width: u32, height: u32, drawn: Drawn) -> (u32, u32) {
    let scale = drawn_scale(width, height, drawn);
    let side = |side: u32| (f64::from(side) * scale).round() as u32;
    (side(width), side(height))
}

/// Converts `image` in `size`, which is not larger than the image.
///
/// Returns `None` for an image that is not whole.
pub fn i420_to_bgra(image: &I420<'_>, size: (u32, u32)) -> Option<VideoFrame> {
    let (out_w, out_h) = size;
    if out_w == 0 || out_h == 0 {
        return None;
    }
    let planes = image.planes()?;

    let mut bgra = vec![0u8; out_w as usize * out_h as usize * 4];
    #[cfg(feature = "livekit")]
    if size == (image.width, image.height) && whole_to_bgra(image, &mut bgra) {
        return Some(VideoFrame::new(out_w, out_h, bgra));
    }
    // The colours come at half the size: scaled like this, a picture drawn
    // small has a colour of its own for every pixel.
    let [y, u, v] = planes.map(|plane| scale(plane, out_w as usize, out_h as usize));
    planes_to_bgra(&y, &u, &v, out_w, out_h, &mut bgra);
    Some(VideoFrame::new(out_w, out_h, bgra))
}

/// Converts the whole image with libyuv's SIMD code (AVX2, SSE, NEON), whose
/// `ARGB` is `[B, G, R, A]` in memory. `false` if it cannot take the image.
#[cfg(feature = "livekit")]
fn whole_to_bgra(image: &I420<'_>, bgra: &mut [u8]) -> bool {
    let chroma_h = image.height.div_ceil(2) as usize;
    let (Ok(width), Ok(height)) = (i32::try_from(image.width), i32::try_from(image.height)) else {
        return false;
    };
    // It wants the last row padded like the others.
    if image.y.len() < image.stride_y as usize * image.height as usize
        || image.u.len() < image.stride_u as usize * chroma_h
        || image.v.len() < image.stride_v as usize * chroma_h
    {
        return false;
    }
    livekit::webrtc::native::yuv_helper::i420_to_argb(
        image.y,
        image.stride_y,
        image.u,
        image.stride_u,
        image.v,
        image.stride_v,
        bgra,
        image.width * 4,
        width,
        height,
    );
    true
}

/// Converts three planes of the same size, without padding.
#[cfg(feature = "livekit")]
fn planes_to_bgra(y: &[u8], u: &[u8], v: &[u8], width: u32, height: u32, bgra: &mut [u8]) {
    let (Ok(w), Ok(h)) = (i32::try_from(width), i32::try_from(height)) else {
        return;
    };
    livekit::webrtc::native::yuv_helper::i444_to_argb(
        y,
        width,
        u,
        width,
        v,
        width,
        bgra,
        width * 4,
        w,
        h,
    );
}

#[cfg(not(feature = "livekit"))]
fn planes_to_bgra(y: &[u8], u: &[u8], v: &[u8], _width: u32, _height: u32, bgra: &mut [u8]) {
    for (((pixel, y), u), v) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(y).zip(u).zip(v) {
        *pixel = yuv_to_bgra(*y, *u, *v);
    }
}

/// Converts a tightly packed BGRA capture (screen capture output) with
/// `stride` bytes per row, leaving out pixels until it is at most
/// `max_width` wide.
pub fn bgra_subsample(
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    max_width: u32,
) -> Option<VideoFrame> {
    if width == 0 || height == 0 || max_width == 0 || stride < width * 4 {
        return None;
    }
    if data.len() < stride as usize * (height as usize - 1) + width as usize * 4 {
        return None;
    }
    let step = width.div_ceil(max_width).max(1);
    let out_w = width.div_ceil(step);
    let out_h = height.div_ceil(step);
    let mut bgra = Vec::with_capacity(out_w as usize * out_h as usize * 4);
    for oy in 0..out_h {
        let row = &data[(oy * step * stride) as usize..];
        for ox in 0..out_w {
            let at = (ox * step) as usize * 4;
            // Desktop capturers can leave the fourth byte undefined.
            bgra.extend_from_slice(&[row[at], row[at + 1], row[at + 2], 255]);
        }
    }
    Some(VideoFrame::new(out_w, out_h, bgra))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, y: u8, u: u8, v: u8) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let cw = width.div_ceil(2);
        let ch = height.div_ceil(2);
        (
            vec![y; (width * height) as usize],
            vec![u; (cw * ch) as usize],
            vec![v; (cw * ch) as usize],
        )
    }

    fn image<'a>(w: u32, h: u32, p: &'a (Vec<u8>, Vec<u8>, Vec<u8>)) -> I420<'a> {
        I420 {
            width: w,
            height: h,
            y: &p.0,
            u: &p.1,
            v: &p.2,
            stride_y: w,
            stride_u: w.div_ceil(2),
            stride_v: w.div_ceil(2),
        }
    }

    #[test]
    fn black_and_white() {
        assert_eq!(yuv_to_bgra(16, 128, 128), [0, 0, 0, 255]);
        assert_eq!(yuv_to_bgra(235, 128, 128), [255, 255, 255, 255]);
    }

    #[test]
    fn primary_colours() {
        // Full-range-ish red in BT.601: Y=82 U=90 V=240.
        let [b, g, r, a] = yuv_to_bgra(82, 90, 240);
        assert!(r > 240 && g < 15 && b < 15 && a == 255, "{r} {g} {b}");
        let [b, g, r, _] = yuv_to_bgra(41, 240, 110);
        assert!(b > 240 && r < 15 && g < 15, "{r} {g} {b}");
    }

    #[test]
    fn converts_even_and_odd_sizes() {
        for (w, h) in [(4, 4), (5, 3), (1, 1)] {
            let planes = solid(w, h, 235, 128, 128);
            let frame = i420_to_bgra(&image(w, h, &planes), (w, h)).expect("converts");
            assert_eq!((frame.width, frame.height), (w, h));
            assert_eq!(frame.bgra.len(), (w * h * 4) as usize);
            assert!(frame.bgra.chunks(4).all(|p| p == [255, 255, 255, 255]));
        }
    }

    #[test]
    fn honours_row_strides() {
        // 2x2 image whose rows are padded to 4 bytes with garbage.
        let y = [235, 235, 0, 0, 16, 16, 0, 0];
        let u = [128, 0];
        let v = [128, 0];
        let image = I420 {
            width: 2,
            height: 2,
            y: &y,
            u: &u,
            v: &v,
            stride_y: 4,
            stride_u: 2,
            stride_v: 2,
        };
        // chroma plane has 1 row of 1 sample, stride 2
        let frame = i420_to_bgra(&image, (2, 2)).expect("converts");
        assert_eq!(&frame.bgra[0..4], &[255, 255, 255, 255]);
        assert_eq!(&frame.bgra[8..12], &[0, 0, 0, 255]);
    }

    fn drawn(width: u32, height: u32, fills: bool) -> Drawn {
        Drawn {
            width,
            height,
            fills,
        }
    }

    #[test]
    fn a_picture_gets_the_pixels_it_covers_on_the_screen() {
        // A share fits into its tile, a camera fills it and is cut off.
        assert_eq!(
            picture_size(2560, 1440, drawn(820, 435, false)),
            (773, 435),
            "as high as the tile"
        );
        assert_eq!(picture_size(2560, 1440, drawn(820, 900, false)), (820, 461));
        assert_eq!(picture_size(1280, 720, drawn(300, 300, true)), (533, 300));
        assert_eq!(picture_size(720, 1280, drawn(400, 225, true)), (400, 711));
    }

    #[test]
    fn zoom_and_full_screen_get_the_whole_picture_and_never_more() {
        for (width, height) in [(2560, 1440), (2400, 1350), (6560, 3480), (3840, 2160)] {
            assert_eq!(
                picture_size(2560, 1440, drawn(width, height, false)),
                (2560, 1440)
            );
        }
        // Full HD is worth a smaller picture.
        assert_eq!(
            picture_size(2560, 1440, drawn(1920, 1080, false)),
            (1920, 1080)
        );
    }

    #[test]
    fn no_size_is_ever_empty() {
        assert_eq!(picture_size(2560, 2, drawn(20, 20, false)), (20, 1));
        assert_eq!(picture_size(2560, 1440, drawn(0, 0, false)), (1, 1));
        assert_eq!(picture_size(0, 0, drawn(20, 20, false)).0, 0);
    }

    #[test]
    fn a_thumbnail_is_not_for_the_graphics_card() {
        assert!(!is_for_graphics_card((128, 72)));
        assert!(is_for_graphics_card((129, 72)));
        assert!(is_for_graphics_card((72, 129)));
    }

    #[test]
    fn small_pictures_keep_their_colours() {
        let mut planes = solid(8, 4, 235, 128, 128);
        // The right half is red.
        for row in 0..4 {
            planes.0[row * 8 + 4..row * 8 + 8].fill(82);
        }
        for row in 0..2 {
            planes.1[row * 4 + 2..row * 4 + 4].fill(90);
            planes.2[row * 4 + 2..row * 4 + 4].fill(240);
        }
        let frame = i420_to_bgra(&image(8, 4, &planes), (4, 2)).expect("converts");
        assert_eq!((frame.width, frame.height), (4, 2));
        assert_eq!(frame.bgra[..4], [255, 255, 255, 255]);
        let [b, g, r, a] = frame.bgra[12..16] else {
            panic!("no fourth pixel")
        };
        assert!(r > 240 && g < 15 && b < 15 && a == 255, "{r} {g} {b}");
    }

    #[test]
    fn rejects_corrupt_frames() {
        let planes = solid(4, 4, 0, 0, 0);
        let mut bad = image(4, 4, &planes);
        bad.width = 100;
        assert!(!bad.is_whole() && image(4, 4, &planes).is_whole());
        for size in [(100, 4), (10, 2)] {
            assert!(i420_to_bgra(&bad, size).is_none());
        }
        assert!(i420_to_bgra(&image(0, 4, &planes), (1, 1)).is_none());
        assert!(i420_to_bgra(&image(4, 4, &planes), (0, 4)).is_none());
    }

    #[test]
    fn bgra_capture_is_subsampled() {
        // 4x2 with stride padding; keep every second pixel.
        let mut data = vec![0u8; 20 * 2];
        for (i, px) in data.chunks_mut(4).enumerate() {
            px.copy_from_slice(&[i as u8, 0, 0, 0]);
        }
        let frame = bgra_subsample(&data, 4, 2, 20, 2).expect("converts");
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(frame.bgra[0], 0);
        assert_eq!(frame.bgra[4], 2);
        assert_eq!(frame.bgra[3], 255);
        assert!(bgra_subsample(&data, 4, 2, 8, 2).is_none());
        assert!(bgra_subsample(&data[..10], 4, 2, 20, 2).is_none());
    }
}
