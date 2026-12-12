//! Decoded pictures (YUV 4:2:0) to the BGRA that GPUI paints, scaled down to
//! the size they are shown at on the way, so a 1080p video in a 400 px box
//! never uploads 8 MB per frame.

/// The size to decode a `source` picture to so it fits in `max` without
/// growing, keeping its aspect ratio; both sides at least 2 and even.
pub fn fit_size(source: (u32, u32), max: (u32, u32)) -> (u32, u32) {
    let (width, height) = (source.0.max(1), source.1.max(1));
    let (max_w, max_h) = (max.0.max(2), max.1.max(2));
    let scale = (f64::from(max_w) / f64::from(width))
        .min(f64::from(max_h) / f64::from(height))
        .min(1.0);
    let even = |side: u32| -> u32 {
        let scaled = (f64::from(side) * scale).round() as u32;
        (scaled & !1).max(2)
    };
    (even(width), even(height))
}

/// One decoded picture: three planes with their row strides.
pub(crate) struct YuvPlanes<'a> {
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    /// Strides of Y, U and V in bytes.
    pub strides: (usize, usize, usize),
    /// Size of the picture (the luma plane) in pixels.
    pub size: (usize, usize),
}

/// The colour matrix of the picture: BT.709 for HD, BT.601 below, which is
/// what streams without colour information mean in practice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Matrix {
    Bt601,
    Bt709,
}

impl Matrix {
    pub(crate) fn for_height(height: usize) -> Self {
        if height >= 720 {
            Self::Bt709
        } else {
            Self::Bt601
        }
    }

    /// (R from V, G from U, G from V, B from U) for limited-range input.
    fn coefficients(self) -> (f32, f32, f32, f32) {
        match self {
            Self::Bt601 => (1.596, 0.392, 0.813, 2.017),
            Self::Bt709 => (1.793, 0.213, 0.533, 2.112),
        }
    }
}

/// Bilinear sample of a plane at the centre-aligned position (`x`, `y`) in
/// that plane's pixels.
fn sample(plane: &[u8], stride: usize, size: (usize, usize), x: f32, y: f32) -> f32 {
    let max_x = size.0.saturating_sub(1) as f32;
    let max_y = size.1.saturating_sub(1) as f32;
    let x = x.clamp(0., max_x);
    let y = y.clamp(0., max_y);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = (
        (x0 + 1).min(size.0.saturating_sub(1)),
        (y0 + 1).min(size.1.saturating_sub(1)),
    );
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |px: usize, py: usize| f32::from(plane.get(py * stride + px).copied().unwrap_or(0));
    let top = at(x0, y0) * (1. - fx) + at(x1, y0) * fx;
    let bottom = at(x0, y1) * (1. - fx) + at(x1, y1) * fx;
    top * (1. - fy) + bottom * fy
}

fn to_byte(value: f32) -> u8 {
    value.round().clamp(0., 255.) as u8
}

/// Converts `planes` to BGRA at `target` size (opaque alpha).
pub(crate) fn yuv_to_bgra(planes: &YuvPlanes<'_>, target: (u32, u32), matrix: Matrix) -> Vec<u8> {
    let (width, height) = (target.0 as usize, target.1 as usize);
    let (src_w, src_h) = planes.size;
    let chroma = (src_w.div_ceil(2), src_h.div_ceil(2));
    let (rv, gu, gv, bu) = matrix.coefficients();
    let scale_x = src_w as f32 / width.max(1) as f32;
    let scale_y = src_h as f32 / height.max(1) as f32;
    let mut out = vec![0u8; width * height * 4];
    for (row, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let sy = (row as f32 + 0.5) * scale_y - 0.5;
        let cy = (row as f32 + 0.5) * scale_y / 2. - 0.5;
        for (column, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let sx = (column as f32 + 0.5) * scale_x - 0.5;
            let cx = (column as f32 + 0.5) * scale_x / 2. - 0.5;
            let luma = sample(planes.y, planes.strides.0, planes.size, sx, sy);
            let u = sample(planes.u, planes.strides.1, chroma, cx, cy) - 128.;
            let v = sample(planes.v, planes.strides.2, chroma, cx, cy) - 128.;
            let y = 1.164 * (luma - 16.);
            pixel[0] = to_byte(y + bu * u);
            pixel[1] = to_byte(y - gu * u - gv * v);
            pixel[2] = to_byte(y + rv * v);
            pixel[3] = 255;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_fit_without_growing_and_stay_even() {
        assert_eq!(fit_size((1920, 1080), (800, 720)), (800, 450));
        assert_eq!(fit_size((1080, 1920), (800, 720)), (404, 720));
        assert_eq!(fit_size((320, 240), (800, 720)), (320, 240));
        assert_eq!(fit_size((321, 241), (800, 720)), (320, 240));
        assert_eq!(fit_size((0, 0), (0, 0)), (2, 2));
    }

    fn flat(y: u8, u: u8, v: u8, size: (usize, usize)) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let chroma = size.0.div_ceil(2) * size.1.div_ceil(2);
        (vec![y; size.0 * size.1], vec![u; chroma], vec![v; chroma])
    }

    fn convert(y: u8, u: u8, v: u8, matrix: Matrix) -> [u8; 4] {
        let size = (4, 4);
        let (py, pu, pv) = flat(y, u, v, size);
        let planes = YuvPlanes {
            y: &py,
            u: &pu,
            v: &pv,
            strides: (4, 2, 2),
            size,
        };
        let out = yuv_to_bgra(&planes, (2, 2), matrix);
        assert_eq!(out.len(), 16);
        [out[0], out[1], out[2], out[3]]
    }

    #[test]
    fn video_black_white_and_red_come_out_right() {
        assert_eq!(convert(16, 128, 128, Matrix::Bt601), [0, 0, 0, 255]);
        assert_eq!(convert(235, 128, 128, Matrix::Bt709), [255, 255, 255, 255]);
        // BT.601 red: Y 81, U 90, V 240.
        let [b, g, r, _] = convert(81, 90, 240, Matrix::Bt601);
        assert!(r > 250 && g < 5 && b < 5, "{b} {g} {r}");
        // BT.709 red: Y 63, U 102, V 240.
        let [b, g, r, _] = convert(63, 102, 240, Matrix::Bt709);
        assert!(r > 250 && g < 5 && b < 5, "{b} {g} {r}");
    }

    #[test]
    fn scaling_averages_neighbouring_pixels() {
        // Left half black, right half white; halved to 2×1 each side keeps
        // its colour.
        let size = (4, 2);
        let y = vec![16, 16, 235, 235, 16, 16, 235, 235];
        let (_, u, v) = flat(0, 128, 128, size);
        let planes = YuvPlanes {
            y: &y,
            u: &u,
            v: &v,
            strides: (4, 2, 2),
            size,
        };
        let out = yuv_to_bgra(&planes, (2, 1), Matrix::Bt601);
        assert!(out[0] < 30, "{out:?}");
        assert!(out[4] > 225, "{out:?}");
    }

    #[test]
    fn strides_wider_than_the_picture_are_respected() {
        let size = (2, 2);
        // Stride 8: the padding bytes are white and must not show.
        let y = vec![16, 16, 255, 255, 255, 255, 255, 255, 16, 16];
        let planes = YuvPlanes {
            y: &y,
            u: &[128],
            v: &[128],
            strides: (8, 1, 1),
            size,
        };
        let out = yuv_to_bgra(&planes, (2, 2), Matrix::Bt601);
        assert!(out.chunks(4).all(|px| px[0] == 0), "{out:?}");
    }

    #[test]
    fn hd_uses_bt709() {
        assert_eq!(Matrix::for_height(1080), Matrix::Bt709);
        assert_eq!(Matrix::for_height(480), Matrix::Bt601);
    }
}
