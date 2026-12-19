//! Converting decoded video to what the UI paints.
//!
//! LiveKit hands out planar YUV (I420); GPUI wants BGRA. The conversion is
//! plain Rust so it is testable without the media stack, and it subsamples
//! frames wider than the caller's limit while converting (see
//! [`crate::share_quality::max_frame_width`]: a camera tile needs far less than
//! a screen share, whose text is read zoomed in).

use crate::view::VideoFrame;

/// How often the UI should repaint video, in milliseconds.
pub const FRAME_INTERVAL_MS: u64 = 66;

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

/// BT.601 limited range, which is what WebRTC encodes.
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

/// Converts `image`, subsampling to at most `max_width` pixels wide.
///
/// Returns `None` for empty images or planes that are too short for the
/// declared size (a corrupt frame must not panic the media thread).
pub fn i420_to_bgra(image: &I420<'_>, max_width: u32) -> Option<VideoFrame> {
    let (width, height) = (image.width, image.height);
    if width == 0 || height == 0 || max_width == 0 {
        return None;
    }
    let chroma_w = width.div_ceil(2);
    let chroma_h = height.div_ceil(2);
    let plane_ok = |plane: &[u8], stride: u32, rows: u32, row_len: u32| {
        stride >= row_len
            && plane.len() >= (stride as usize) * (rows as usize - 1) + row_len as usize
    };
    if !(plane_ok(image.y, image.stride_y, height, width)
        && plane_ok(image.u, image.stride_u, chroma_h, chroma_w)
        && plane_ok(image.v, image.stride_v, chroma_h, chroma_w))
    {
        return None;
    }

    // Integer subsampling factor keeps pixels square.
    let step = width.div_ceil(max_width).max(1);
    let out_w = width.div_ceil(step);
    let out_h = height.div_ceil(step);
    let mut bgra = vec![0u8; out_w as usize * out_h as usize * 4];

    // Fast path: 1:1 conversion via libyuv SIMD (AVX2/SSE/NEON). In libyuv's
    // little-endian naming, `ARGB` is `[B, G, R, A]` in memory.
    #[cfg(feature = "livekit")]
    if step == 1
        && image.y.len() >= image.stride_y as usize * height as usize
        && image.u.len() >= image.stride_u as usize * chroma_h as usize
        && image.v.len() >= image.stride_v as usize * chroma_h as usize
        && let (Ok(w), Ok(h)) = (i32::try_from(width), i32::try_from(height))
    {
        livekit::webrtc::native::yuv_helper::i420_to_argb(
            image.y,
            image.stride_y,
            image.u,
            image.stride_u,
            image.v,
            image.stride_v,
            &mut bgra,
            out_w * 4,
            w,
            h,
        );
        return Some(VideoFrame {
            width: out_w,
            height: out_h,
            bgra,
        });
    }

    for (oy, out_row) in bgra.chunks_exact_mut(out_w as usize * 4).enumerate() {
        let sy = oy as u32 * step;
        let y_row = &image.y[(sy * image.stride_y) as usize..];
        let u_row = &image.u[((sy / 2) * image.stride_u) as usize..];
        let v_row = &image.v[((sy / 2) * image.stride_v) as usize..];
        for (ox, pixel) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let sx = ox * step as usize;
            pixel.copy_from_slice(&yuv_to_bgra(y_row[sx], u_row[sx / 2], v_row[sx / 2]));
        }
    }
    Some(VideoFrame {
        width: out_w,
        height: out_h,
        bgra,
    })
}

/// Converts a tightly packed BGRA capture (screen capture output) with
/// `stride` bytes per row, subsampling like [`i420_to_bgra`].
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
    Some(VideoFrame {
        width: out_w,
        height: out_h,
        bgra,
    })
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
            let frame = i420_to_bgra(&image(w, h, &planes), 1280).expect("converts");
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
        let frame = i420_to_bgra(&image, 1280).expect("converts");
        assert_eq!(&frame.bgra[0..4], &[255, 255, 255, 255]);
        assert_eq!(&frame.bgra[8..12], &[0, 0, 0, 255]);
    }

    #[test]
    fn subsamples_wide_frames() {
        let planes = solid(2560, 1440, 235, 128, 128);
        let frame = i420_to_bgra(&image(2560, 1440, &planes), 1280).expect("converts");
        assert_eq!((frame.width, frame.height), (1280, 720));
    }

    #[test]
    fn rejects_corrupt_frames() {
        let planes = solid(4, 4, 0, 0, 0);
        let mut bad = image(4, 4, &planes);
        bad.width = 100;
        assert!(i420_to_bgra(&bad, 1280).is_none());
        assert!(i420_to_bgra(&image(0, 4, &planes), 1280).is_none());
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
