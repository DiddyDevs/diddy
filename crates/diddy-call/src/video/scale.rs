//! Scaling one plane of a picture.
//!
//! Smaller, every pixel is the average of the area it covers: small text stays
//! legible at any size and nothing flickers while it moves. Larger (the colours
//! of a picture shown between half and full size), it is interpolated.

use std::sync::{Arc, Mutex, PoisonError};

/// One plane of 8-bit samples.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

/// What the weights of the rows are fractions of: small enough that a whole sum of samples fits
/// into 16 bits, so that the compiler adds up eight or more of them at once.
const ROW: u32 = 1 << 8;
/// The same for the columns, whose sums have 32 bits.
const COLUMN: u32 = 1 << 14;

/// Which samples of a line make up each sample of the scaled line.
struct Taps {
    /// How many each one is made of.
    count: usize,
    first: Vec<usize>,
    /// `count` for each; those of one sample add up to the `one` it was made with.
    weights: Vec<u16>,
}

/// The sizes in use, so that not every frame works them out again: a few videos, each with one
/// size for the brightness and one for the colours, across and down.
const KEPT_TAPS: usize = 24;

/// From how many samples to how many, and what their weights are fractions of.
type Sizes = (usize, usize, u32);

/// Used last at the end.
static TAPS: Mutex<Vec<(Sizes, Arc<Taps>)>> = Mutex::new(Vec::new());

/// The taps from `from` samples to `to`, made once.
fn taps(from: usize, to: usize, one: u32) -> Arc<Taps> {
    let sizes = (from, to, one);
    let mut kept = TAPS.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = match kept.iter().position(|(known, _)| *known == sizes) {
        Some(at) => kept.remove(at),
        None => {
            if kept.len() >= KEPT_TAPS {
                kept.remove(0);
            }
            (sizes, Arc::new(Taps::new(from, to, one)))
        }
    };
    let taps = entry.1.clone();
    kept.push(entry);
    taps
}

impl Taps {
    fn new(from: usize, to: usize, one: u32) -> Self {
        let ratio = from as f64 / to as f64;
        // An area that starts inside a sample reaches into one more.
        let count = (ratio.max(1.).ceil() as usize + 1).min(from);
        let mut first = Vec::with_capacity(to);
        let mut weights = Vec::with_capacity(to * count);
        for index in 0..to {
            // Below one sample the area grows to one, which interpolates.
            let middle = (index as f64 + 0.5) * ratio;
            let half = ratio.max(1.) / 2.;
            let (start, end) = (middle - half, middle + half);
            let begin = (start.max(0.) as usize).min(from - count);
            let last = from - 1;
            let mut line = vec![0_f64; count];
            for sample in start.floor() as i64..end.ceil() as i64 {
                let covered = (end.min(sample as f64 + 1.) - start.max(sample as f64)).max(0.);
                // Beyond the edge the picture goes on as it ends.
                let inside = sample.clamp(0, last as i64) as usize;
                if let Some(weight) = line.get_mut(inside.saturating_sub(begin)) {
                    *weight += covered;
                }
            }
            let sum: f64 = line.iter().sum();
            // Round boundaries, so even a wide footprint shares the rounding
            // error and no sample has to absorb more than its own weight.
            let mut covered = 0.;
            let mut previous = 0;
            for weight in line {
                covered += weight;
                let boundary = (covered / sum * f64::from(one)).round() as u32;
                weights.push((boundary - previous) as u16);
                previous = boundary;
            }
            first.push(begin);
        }
        Self {
            count,
            first,
            weights,
        }
    }

    fn of(&self, index: usize) -> (usize, &[u16]) {
        let at = index * self.count;
        (self.first[index], &self.weights[at..at + self.count])
    }
}

/// `plane` in `width` by `height`, without padding between the rows.
///
/// Neither size may be empty, and the data has to hold the plane.
pub fn scale(plane: Plane<'_>, width: usize, height: usize) -> Vec<u8> {
    let row = |y: usize| &plane.data[y * plane.stride..][..plane.width];
    let mut out = Vec::with_capacity(width * height);
    if (width, height) == (plane.width, plane.height) {
        for y in 0..height {
            out.extend_from_slice(row(y));
        }
        return out;
    }
    let columns = taps(plane.width, width, COLUMN);
    let rows = taps(plane.height, height, ROW);
    let mut line = vec![0_u16; plane.width];
    for y in 0..height {
        line.fill(0);
        let (first, weights) = rows.of(y);
        for (at, &weight) in weights
            .iter()
            .enumerate()
            .filter(|(_, weight)| **weight > 0)
        {
            for (sum, &sample) in line.iter_mut().zip(row(first + at)) {
                // Never more than `ROW` times the largest sample.
                *sum = sum.wrapping_add(weight.wrapping_mul(u16::from(sample)));
            }
        }
        // With the number known the compiler unrolls the sums; up to a quarter of the size.
        match columns.count {
            2 => shrink_line::<2>(&line, &columns, &mut out),
            3 => shrink_line::<3>(&line, &columns, &mut out),
            4 => shrink_line::<4>(&line, &columns, &mut out),
            5 => shrink_line::<5>(&line, &columns, &mut out),
            _ => out.extend((0..width).map(|x| {
                let (first, weights) = columns.of(x);
                weighted(weights, &line[first..])
            })),
        }
    }
    out
}

/// One row of the result from `line`, whose samples are [`ROW`] times as large, with `COUNT` taps
/// for each sample.
fn shrink_line<const COUNT: usize>(line: &[u16], columns: &Taps, out: &mut Vec<u8>) {
    let (weights, _) = columns.weights.as_chunks::<COUNT>();
    out.extend(columns.first.iter().zip(weights).map(|(&first, weights)| {
        let samples = &line[first..first + COUNT];
        weighted(weights, samples)
    }));
}

#[inline(always)]
fn weighted(weights: &[u16], samples: &[u16]) -> u8 {
    let sum: u32 = weights
        .iter()
        .zip(samples)
        .map(|(&weight, &sample)| u32::from(weight) * u32::from(sample))
        .sum();
    ((sum + (1 << 21)) >> 22).min(255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumbnail_rows_share_rounding_error() {
        let taps = Taps::new(1080, 36, ROW);
        for row in taps.weights.chunks_exact(taps.count) {
            assert_eq!(row.iter().copied().sum::<u16>(), ROW as u16);
            assert!(row.iter().all(|w| matches!(w, 0 | 8 | 9)));
        }
    }

    fn plane(data: &[u8], width: usize) -> Plane<'_> {
        Plane {
            data,
            stride: width,
            width,
            height: data.len() / width,
        }
    }

    #[test]
    fn the_same_size_only_loses_the_padding() {
        let padded = Plane {
            data: &[1, 2, 9, 3, 4, 9],
            stride: 3,
            width: 2,
            height: 2,
        };
        assert_eq!(scale(padded, 2, 2), [1, 2, 3, 4]);
    }

    #[test]
    fn half_the_size_averages_four_pixels() {
        let picture = plane(&[0, 100, 50, 50, 100, 200, 50, 50], 4);
        assert_eq!(scale(picture, 2, 1), [100, 50]);
    }

    #[test]
    fn a_pixel_counts_as_much_as_is_covered_of_it() {
        // Three to two: each takes one and a half.
        assert_eq!(scale(plane(&[0, 90, 240], 3), 2, 1), [30, 190]);
    }

    #[test]
    fn larger_goes_smoothly_from_one_pixel_to_the_next() {
        assert_eq!(scale(plane(&[0, 200], 2), 4, 1), [0, 50, 150, 200]);
    }

    #[test]
    fn flat_pictures_stay_flat_at_every_size() {
        for value in [0, 16, 235, 255] {
            let data = vec![value; 37 * 23];
            for (width, height) in [(1, 1), (5, 23), (36, 22), (37, 1), (50, 40), (13, 60)] {
                let scaled = scale(plane(&data, 37), width, height);
                assert_eq!(scaled.len(), width * height);
                assert!(
                    scaled.iter().all(|v| *v == value),
                    "{value} {width}x{height}"
                );
            }
        }
    }

    #[test]
    fn the_lookup_of_sizes_stays_small_and_right() {
        let data: Vec<u8> = (0..=255).collect();
        let first = scale(plane(&data, 256), 100, 1);
        for width in 1..100 {
            scale(plane(&data, 256), width, 1);
        }
        let kept = TAPS.lock().unwrap_or_else(PoisonError::into_inner).len();
        assert!(kept <= KEPT_TAPS);
        assert_eq!(scale(plane(&data, 256), 100, 1), first);
    }

    #[test]
    fn every_number_of_taps_gives_the_average() {
        // A ramp keeps its middle at every scale, whichever way it is added up.
        let data: Vec<u8> = (0..240).collect();
        for width in [200, 120, 80, 60, 48, 30, 8] {
            let scaled = scale(plane(&data, 240), width, 1);
            let step = 240. / width as f64;
            for (x, value) in scaled.iter().enumerate() {
                let middle = (x as f64 + 0.5) * step - 0.5;
                assert!((f64::from(*value) - middle).abs() <= 1., "{width}: {x}");
            }
        }
    }

    #[test]
    fn every_line_of_thin_stripes_leaves_the_same_trace() {
        // Leaving pixels out would keep some of the lines and lose others.
        let data: Vec<u8> = (0..300).map(|x| if x % 2 == 0 { 255 } else { 0 }).collect();
        let scaled = scale(plane(&data, 300), 100, 1);
        assert!(scaled.iter().all(|v| (80..=175).contains(v)), "{scaled:?}");
    }
}
