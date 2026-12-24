#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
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

    /// Fixed-point 8-bit `(rv, gu, gv, bu)` coefficients for limited-range
    /// input (`Y = 298 * (luma - 16)`).
    fn fixed_coefficients(self) -> (i16, i16, i16, i16) {
        match self {
            Self::Bt601 => (409, 100, 208, 516),
            Self::Bt709 => (459, 55, 136, 541),
        }
    }
}

/// Precomputed bilinear lookup entry: `(i0, i1, frac_8bit)`.
#[derive(Clone, Copy)]
struct Tap {
    i0: usize,
    i1: usize,
    /// Interpolation weight in `0..=256`.
    weight: u16,
}

/// Builds centre-aligned bilinear taps for `dst_len` output samples mapped
/// from `luma_src_len` source luma pixels onto a plane of length `plane_len`
/// (`half_step = true` for 4:2:0 chroma planes so odd luma sizes match
/// `(idx + 0.5) * (luma_src_len / dst_len) / 2.0 - 0.5`).
fn build_taps(dst_len: usize, luma_src_len: usize, plane_len: usize, half_step: bool) -> Vec<Tap> {
    let scale = luma_src_len as f32 / dst_len.max(1) as f32;
    let max_idx = plane_len.saturating_sub(1);
    let max_f = max_idx as f32;
    let factor = if half_step { scale * 0.5 } else { scale };
    let mut taps = Vec::with_capacity(dst_len);
    for i in 0..dst_len {
        let pos = ((i as f32 + 0.5) * factor - 0.5).clamp(0.0, max_f);
        let i0 = pos as usize;
        let i1 = (i0 + 1).min(max_idx);
        let weight = ((pos - i0 as f32) * 256.0).round() as u16;
        taps.push(Tap { i0, i1, weight });
    }
    taps
}

/// Blends two rows of a plane by `weight` (0..=256) of the second one, each
/// value 256 times the sample. Blending the rows first and the columns after
/// it in [`blend_columns`] gives the same numbers as blending the four samples
/// around each pixel, for a fraction of the work, in loops the compiler turns
/// into vector instructions.
#[inline]
fn blend_rows(row0: &[u8], row1: &[u8], weight: u16, out: &mut [u16]) {
    let first = 256 - weight;
    for ((out, &a), &b) in out.iter_mut().zip(row0).zip(row1) {
        *out = u16::from(a) * first + u16::from(b) * weight;
    }
}

/// The samples at `taps` of a row of [`blend_rows`].
#[inline]
fn blend_columns(row: &[u16], taps: &[Tap], out: &mut [u8]) {
    for (out, tap) in out.iter_mut().zip(taps) {
        let weight = u32::from(tap.weight);
        let sum = u32::from(row[tap.i0]) * (256 - weight) + u32::from(row[tap.i1]) * weight;
        *out = ((sum + 32_768) >> 16) as u8;
    }
}

/// One row of pixels from its samples.
#[inline]
fn write_pixels(y: &[u8], u: &[u8], v: &[u8], matrix: Matrix, line: &mut [u8]) {
    let (rv, gu, gv, bu) = matrix.fixed_coefficients();
    let byte = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u32;
    let pixels = line.as_chunks_mut::<4>().0;
    for (((pixel, &y), &u), &v) in pixels.iter_mut().zip(y).zip(u).zip(v) {
        // 16 bits for the compiler: it multiplies more of those at once.
        let (y, u, v) = (i16::from(y) - 16, i16::from(u) - 128, i16::from(v) - 128);
        let y = 298 * i32::from(y);
        let blue = byte(y + i32::from(bu) * i32::from(u));
        let green = byte(y - i32::from(gu) * i32::from(u) - i32::from(gv) * i32::from(v));
        let red = byte(y + i32::from(rv) * i32::from(v));
        *pixel = (blue | green << 8 | red << 16 | 0xff00_0000).to_le_bytes();
    }
}

/// The samples of one row while it is converted: a blended row of a plane,
/// and the row of pixels in Y, U and V.
#[derive(Default)]
struct Rows {
    blended: Vec<u16>,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

/// Reusable YUV 4:2:0 to BGRA converter that caches bilinear `Tap` tables
/// across frames of the same `(source, target)` dimensions and writes into
/// caller-supplied buffers.
#[derive(Default)]
pub(crate) struct Converter {
    dims: Option<(usize, usize, usize, usize)>,
    y_x_taps: Vec<Tap>,
    c_x_taps: Vec<Tap>,
    y_y_taps: Vec<Tap>,
    c_y_taps: Vec<Tap>,
    rows: Rows,
}

impl Converter {
    fn ensure_taps(&mut self, src_w: usize, src_h: usize, width: usize, height: usize) {
        let key = (src_w, src_h, width, height);
        if self.dims == Some(key) {
            return;
        }
        let chroma = (src_w.div_ceil(2), src_h.div_ceil(2));
        self.c_x_taps = build_taps(width, src_w, chroma.0, true);
        self.c_y_taps = build_taps(height, src_h, chroma.1, true);
        if width == src_w && height == src_h {
            self.y_x_taps.clear();
            self.y_y_taps.clear();
        } else {
            self.y_x_taps = build_taps(width, src_w, src_w, false);
            self.y_y_taps = build_taps(height, src_h, src_h, false);
        }
        self.dims = Some(key);
    }

    /// Converts `planes` to BGRA at `target` size (opaque alpha), writing into
    /// `out` and reusing its existing capacity when possible.
    pub(crate) fn convert_into(
        &mut self,
        planes: &YuvPlanes<'_>,
        target: (u32, u32),
        matrix: Matrix,
        out: &mut Vec<u8>,
    ) {
        let (width, height) = (target.0 as usize, target.1 as usize);
        let (src_w, src_h) = planes.size;
        let len = width * height * 4;
        if width == 0 || height == 0 || src_w == 0 || src_h == 0 {
            out.clear();
            out.resize(len, 0);
            return;
        }
        let chroma = (src_w.div_ceil(2), src_h.div_ceil(2));
        let planes_valid = planes.strides.0 >= src_w
            && planes.strides.1 >= chroma.0
            && planes.strides.2 >= chroma.0
            && planes.y.len() >= planes.strides.0 * (src_h - 1) + src_w
            && planes.u.len() >= planes.strides.1 * (chroma.1 - 1) + chroma.0
            && planes.v.len() >= planes.strides.2 * (chroma.1 - 1) + chroma.0;

        if !planes_valid {
            out.clear();
            out.resize(len, 0);
            return;
        }

        out.resize(len, 0);
        self.ensure_taps(src_w, src_h, width, height);
        let Rows { blended, y, u, v } = &mut self.rows;
        blended.resize(src_w.max(chroma.0), 0);
        for row in [&mut *y, &mut *u, &mut *v] {
            row.resize(width, 0);
        }
        // One row of `plane` at the pixels of the target.
        let mut sample =
            |plane: &[u8], stride: usize, len: usize, at: Tap, taps: &[Tap], out: &mut [u8]| {
                let blended = &mut blended[..len];
                blend_rows(
                    &plane[at.i0 * stride..][..len],
                    &plane[at.i1 * stride..][..len],
                    at.weight,
                    blended,
                );
                blend_columns(blended, taps, out);
            };
        let same_size = width == src_w && height == src_h;
        for (row, line) in out.chunks_exact_mut(width * 4).enumerate() {
            let (stride_y, stride_u, stride_v) = planes.strides;
            if same_size {
                y.copy_from_slice(&planes.y[row * stride_y..][..width]);
            } else {
                let at = self.y_y_taps[row];
                sample(planes.y, stride_y, src_w, at, &self.y_x_taps, y);
            }
            let at = self.c_y_taps[row];
            sample(planes.u, stride_u, chroma.0, at, &self.c_x_taps, u);
            sample(planes.v, stride_v, chroma.0, at, &self.c_x_taps, v);
            write_pixels(y, u, v, matrix, line);
        }
    }
}

/// Converts `planes` to BGRA at `target` size (opaque alpha).
#[cfg(test)]
pub(crate) fn yuv_to_bgra(planes: &YuvPlanes<'_>, target: (u32, u32), matrix: Matrix) -> Vec<u8> {
    let mut out = Vec::new();
    Converter::default().convert_into(planes, target, matrix, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converter_reuses_taps_and_buffer_across_frames_and_resizes() {
        let size = (4, 4);
        let (py, pu, pv) = flat(81, 90, 240, size);
        let planes = YuvPlanes {
            y: &py,
            u: &pu,
            v: &pv,
            strides: (4, 2, 2),
            size,
        };
        let mut converter = Converter::default();
        let mut buf = vec![0xAA; 64];
        converter.convert_into(&planes, (4, 4), Matrix::Bt601, &mut buf);
        assert_eq!(buf, yuv_to_bgra(&planes, (4, 4), Matrix::Bt601));
        // Second call at same size reuses cached taps and existing buffer capacity.
        let ptr = buf.as_ptr();
        converter.convert_into(&planes, (4, 4), Matrix::Bt601, &mut buf);
        assert_eq!(buf.as_ptr(), ptr);
        assert_eq!(buf, yuv_to_bgra(&planes, (4, 4), Matrix::Bt601));
        // Resize updates taps and matches stateless conversion.
        converter.convert_into(&planes, (2, 2), Matrix::Bt601, &mut buf);
        assert_eq!(buf, yuv_to_bgra(&planes, (2, 2), Matrix::Bt601));
    }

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

    #[test]
    fn odd_dimensions_keep_chroma_aligned_and_interpolated() {
        // 5x2 luma -> 3x1 chroma: left chroma sample is grey (128), right two
        // are saturated red-ish (V=240). Scaling 5x2 -> 4x2 must sample chroma
        // using the luma scale (5/4 / 2), not ceil(5/2)/4.
        let size = (5, 2);
        let y = vec![128; 10];
        let u = vec![128, 128, 128];
        let v = vec![128, 240, 240];
        let planes = YuvPlanes {
            y: &y,
            u: &u,
            v: &v,
            strides: (5, 3, 3),
            size,
        };
        let scaled = yuv_to_bgra(&planes, (4, 2), Matrix::Bt601);
        // Column 0 is near chroma 0 (neutral); column 3 is near chroma 1.6875 (red).
        assert_eq!(scaled[2], scaled[0]);
        assert!(scaled[3 * 4 + 2] > scaled[3 * 4] + 100);

        // 1:1 path must also interpolate chroma smoothly between columns 0 and 2.
        let one_to_one = yuv_to_bgra(&planes, (5, 2), Matrix::Bt601);
        let r0 = one_to_one[2];
        let r1 = one_to_one[4 + 2];
        let r2 = one_to_one[2 * 4 + 2];
        assert!(
            r0 < r1 && r1 < r2,
            "expected smooth chroma ramp: {r0} {r1} {r2}"
        );
    }

    /// The definition of the conversion: the four samples around each pixel,
    /// weighted, then the colour matrix.
    fn pixel_by_pixel(planes: &YuvPlanes<'_>, target: (u32, u32), matrix: Matrix) -> Vec<u8> {
        let (width, height) = (target.0 as usize, target.1 as usize);
        let (src_w, src_h) = planes.size;
        let taps = |half: bool| {
            let plane = |side: usize| if half { side.div_ceil(2) } else { side };
            (
                build_taps(width, src_w, plane(src_w), half),
                build_taps(height, src_h, plane(src_h), half),
            )
        };
        let (luma, chroma) = (taps(false), taps(true));
        let sample = |plane: &[u8], stride: usize, x: Tap, y: Tap| {
            let at = |row: usize, column: usize| i32::from(plane[row * stride + column]);
            let (fx, fy) = (i32::from(x.weight), i32::from(y.weight));
            let top = at(y.i0, x.i0) * (256 - fx) + at(y.i0, x.i1) * fx;
            let bottom = at(y.i1, x.i0) * (256 - fx) + at(y.i1, x.i1) * fx;
            (top * (256 - fy) + bottom * fy + 32_768) >> 16
        };
        let (rv, gu, gv, bu) = matrix.fixed_coefficients();
        let [rv, gu, gv, bu] = [rv, gu, gv, bu].map(i32::from);
        let byte = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u8;
        let mut out = Vec::new();
        for row in 0..height {
            for column in 0..width {
                let (cx, cy) = (chroma.0[column], chroma.1[row]);
                let y =
                    298 * (sample(planes.y, planes.strides.0, luma.0[column], luma.1[row]) - 16);
                let u = sample(planes.u, planes.strides.1, cx, cy) - 128;
                let v = sample(planes.v, planes.strides.2, cx, cy) - 128;
                out.extend([
                    byte(y + bu * u),
                    byte(y - gu * u - gv * v),
                    byte(y + rv * v),
                    255,
                ]);
            }
        }
        out
    }

    #[test]
    fn converting_row_by_row_changes_no_pixel() {
        let size = (62usize, 46usize);
        let strides = (70, 40, 36);
        // Every sample value, also the ones outside the limited range.
        let noise = |len: usize, seed: usize| -> Vec<u8> {
            (0..len)
                .map(|i| ((i * i * 31 + i * seed) >> 3) as u8)
                .collect()
        };
        let (y, u, v) = (
            noise(strides.0 * size.1, 7),
            noise(strides.1 * size.1.div_ceil(2), 13),
            noise(strides.2 * size.1.div_ceil(2), 29),
        );
        let planes = YuvPlanes {
            y: &y,
            u: &u,
            v: &v,
            strides,
            size,
        };
        for matrix in [Matrix::Bt601, Matrix::Bt709] {
            for target in [(62, 46), (40, 30), (22, 16)] {
                assert_eq!(
                    yuv_to_bgra(&planes, target, matrix),
                    pixel_by_pixel(&planes, target, matrix),
                    "{matrix:?} {target:?}"
                );
            }
        }
    }
}
